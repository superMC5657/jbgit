//! Only the input adapter sees desktop or SGR pixels. All ordinary hits stay
//! in the terminal's zero-based character grid.
use std::time::{Duration, Instant};

use crossterm::event::{Event, MouseButton, MouseEvent, MouseEventKind};

use super::native::{Pointer, Sample, Sampler};
use crate::app::{Action, AppState, DragState};
use crate::graph::renderer::CellPixelSize;
use crate::input::route_terminal_event;

pub(super) const SAMPLE_PERIOD: Duration = Duration::from_millis(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Cells,
    Sgr(CellPixelSize),
    Native,
}

impl Mode {
    #[cfg(unix)]
    pub(super) fn should_probe_sgr(cell: Option<CellPixelSize>) -> bool {
        Self::should_probe_sgr_with(|key| std::env::var(key).ok(), cell, cfg!(unix))
    }

    #[cfg(unix)]
    fn should_probe_sgr_with(
        env: impl Fn(&str) -> Option<String>,
        cell: Option<CellPixelSize>,
        vt_input: bool,
    ) -> bool {
        if !vt_input || !cell.is_some_and(|c| c.is_usable()) {
            return false;
        }
        let pref = env("JBGIT_MOUSE").unwrap_or_default();
        if matches!(pref.as_str(), "cell" | "native" | "sgr") {
            return false;
        }
        !is_mux(&env) && is_pixel_terminal(&env)
    }

    pub(super) fn detect(cell: Option<CellPixelSize>, sgr_probed: bool) -> Self {
        Self::choose(|key| std::env::var(key).ok(), cell, cfg!(unix), sgr_probed)
    }

    // Auto-enabling SGR 1016 requires both a known pixel-capable environment
    // and an affirmative DECRQM (`\x1b[?1016$p`) startup probe, preventing
    // coordinate corruption when env vars are inherited by non-1016 terminals.
    fn choose(
        env: impl Fn(&str) -> Option<String>,
        cell: Option<CellPixelSize>,
        vt_input: bool,
        sgr_probed: bool,
    ) -> Self {
        let pref = env("JBGIT_MOUSE").unwrap_or_default();
        if pref == "cell" || is_mux(&env) {
            return Self::Cells;
        }
        let pixel_terminal = is_pixel_terminal(&env);
        if vt_input
            && pref != "native"
            && (pref == "sgr" || (pixel_terminal && sgr_probed))
            && let Some(size) = cell.filter(|c| c.is_usable())
        {
            return Self::Sgr(size);
        }
        if pref == "sgr"
            || [
                "SSH_CONNECTION",
                "SSH_CLIENT",
                "SSH_TTY",
                "WAYLAND_DISPLAY",
                "WSL_DISTRO_NAME",
            ]
            .iter()
            .any(|key| env(key).is_some())
            || env("XDG_SESSION_TYPE").as_deref() == Some("wayland")
        {
            return Self::Cells;
        }
        Self::Native
    }

    fn normalize(self, mouse: &mut MouseEvent) -> Option<f64> {
        let Self::Sgr(size) = self else { return None };
        // Crossterm has already converted SGR's one-based coordinates to zero-based.
        let y = f64::from(mouse.row) / f64::from(size.height);
        mouse.column /= size.width;
        mouse.row /= size.height;
        Some(y)
    }
}

fn is_mux(env: &impl Fn(&str) -> Option<String>) -> bool {
    let term = env("TERM").unwrap_or_default();
    env("TMUX").is_some()
        || env("STY").is_some()
        || env("ZELLIJ").is_some()
        || term.starts_with("screen")
        || term.starts_with("tmux")
}

fn is_pixel_terminal(env: &impl Fn(&str) -> Option<String>) -> bool {
    let term = env("TERM").unwrap_or_default();
    let program = env("TERM_PROGRAM").unwrap_or_default();
    matches!(term.as_str(), "xterm-kitty" | "xterm-ghostty")
        || matches!(program.as_str(), "WezTerm" | "ghostty")
        || env("KITTY_WINDOW_ID").is_some()
        || env("XTERM_VERSION").is_some_and(|v| {
            v.split_once('(')
                .and_then(|(_, s)| s.strip_suffix(')'))
                .and_then(|s| s.parse::<u32>().ok())
                .is_some_and(|n| n >= 359)
        })
}

#[derive(Debug)]
struct Anchor {
    start: usize,
    row: u16,
    origin_y: f64,
    last_y: f64,
    accumulated: f64,
    last_boundary: Option<(u16, f64)>,
}

impl Anchor {
    fn new(start: usize, row: u16, y: f64) -> Self {
        Self {
            start,
            row,
            origin_y: y,
            last_y: y,
            accumulated: 0.,
            last_boundary: None,
        }
    }

    // Integrate pointer deltas incrementally so cell-height calibration never
    // rescales earlier travel. Terminal drag events calibrate cell height and
    // keep drift within +-1 cell; off-window native polls continue smoothly
    // across the full track without locking to a stale terminal row.
    fn displacement(&mut self, row: u16, y: f64, height: &mut f64, from_terminal: bool) -> f64 {
        if from_terminal {
            if let Some((last_row, last_y)) = self.last_boundary {
                if row != last_row {
                    let measured = (y - last_y) / (f64::from(row) - f64::from(last_row));
                    if (5.0..=256.0).contains(&measured) {
                        *height = (*height + measured) / 2.;
                    }
                    self.last_boundary = Some((row, y));
                }
            } else if row != self.row {
                self.last_boundary = Some((row, y));
            }
        }
        self.accumulated += (y - self.last_y) / *height;
        self.last_y = y;
        if from_terminal {
            let rows = f64::from(row) - f64::from(self.row);
            self.accumulated = self.accumulated.clamp(rows - 1., rows + 1.);
        }
        self.accumulated
    }
}

pub(crate) struct Input {
    mode: Mode,
    height: f64,
    anchor: Option<Anchor>,
    sampler: Sampler,
    local: Option<(Pointer, Instant)>,
}

impl Input {
    pub(super) fn new(mode: Mode, cell: Option<CellPixelSize>) -> Self {
        let height = if cfg!(target_os = "macos") && mode == Mode::Native {
            // CGEvent::location reports 1x Cocoa points whereas TIOCGWINSZ on
            // Retina displays may report 2x physical pixels.
            20.
        } else {
            cell.map_or(20., |s| f64::from(s.height))
        };
        Self {
            mode,
            height,
            anchor: None,
            sampler: Sampler::default(),
            local: None,
        }
    }

    /// Updates pixel cell metrics on resize without enabling SGR 1016 mid-session.
    /// Returns `true` if SGR 1016 remains active after the update.
    pub(super) fn update_cell(&mut self, cell: Option<CellPixelSize>) -> bool {
        match self.mode {
            Mode::Sgr(_) => {
                if let Some(size) = cell.filter(|c| c.is_usable()) {
                    self.mode = Mode::Sgr(size);
                    self.height = f64::from(size.height);
                    true
                } else {
                    self.mode = Mode::Cells;
                    self.cancel();
                    false
                }
            }
            Mode::Native => {
                if !cfg!(target_os = "macos")
                    && let Some(size) = cell.filter(|c| c.is_usable())
                {
                    self.height = f64::from(size.height);
                }
                false
            }
            Mode::Cells => false,
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.local.as_ref().map(|(_, due)| *due)
    }

    fn cancel(&mut self) {
        self.anchor = None;
        self.local = None;
    }

    pub fn route(&mut self, mut event: Event, state: &AppState) -> Vec<Action> {
        let Event::Mouse(ref mut mouse) = event else {
            if matches!(
                event,
                Event::Resize(..) | Event::FocusLost | Event::Key(_) | Event::Paste(_)
            ) {
                self.cancel();
                if matches!(state.drag_state, Some(DragState::Scrollbar(_))) {
                    let mut actions = vec![Action::SetDragState(None)];
                    actions.extend(route_terminal_event(&event, state));
                    return actions;
                }
            }
            return route_terminal_event(&event, state);
        };
        let y = self.mode.normalize(mouse);
        let row = mouse.row;
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.cancel();
                let actions = route_terminal_event(&event, state);
                if let Some(Action::SetDragState(Some(DragState::Scrollbar(drag)))) = actions.last()
                {
                    if let Some(y) = y {
                        self.anchor = Some(Anchor::new(drag.offset, row, y));
                    } else if self.mode == Mode::Native
                        && let Some(pointer) = self.sampler.start()
                    {
                        if let Sample::Pressed(y) = pointer.sample() {
                            self.anchor = Some(Anchor::new(drag.offset, row, y));
                        }
                        self.local = Some((pointer, state.now() + SAMPLE_PERIOD));
                    }
                }
                actions
            }
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                let release = mouse.kind == MouseEventKind::Up(MouseButton::Left);
                let actions = if let (Some(DragState::Scrollbar(drag)), Some(anchor), Some(y)) =
                    (state.drag_state, self.anchor.as_ref(), y)
                {
                    let mut actions = drag.precise(state, row, anchor.start, y - anchor.origin_y);
                    if release {
                        actions.push(Action::SetDragState(None));
                    }
                    actions
                } else if !release && let Some(actions) = self.sample(state, row, true) {
                    actions
                } else {
                    route_terminal_event(&event, state)
                };
                if release {
                    self.cancel();
                }
                actions
            }
            MouseEventKind::ScrollUp
            | MouseEventKind::ScrollDown
            | MouseEventKind::Down(MouseButton::Right | MouseButton::Middle) => {
                self.cancel();
                let mut actions = if matches!(state.drag_state, Some(DragState::Scrollbar(_))) {
                    vec![Action::SetDragState(None)]
                } else {
                    Vec::new()
                };
                actions.extend(route_terminal_event(&event, state));
                actions
            }
            _ => route_terminal_event(&event, state),
        }
    }

    fn sample(&mut self, state: &AppState, row: u16, from_terminal: bool) -> Option<Vec<Action>> {
        let (pointer, _) = self.local.as_ref()?;
        let Some(DragState::Scrollbar(drag)) = state.drag_state else {
            self.cancel();
            return None;
        };
        let y = match pointer.sample() {
            Sample::Pressed(y) => y,
            #[cfg(any(target_os = "linux", test))]
            Sample::Starting => {
                // Once cell interpolation starts, switching to a late native
                // anchor would stop the gesture short of its destination.
                if from_terminal && row != drag.row {
                    self.cancel();
                }
                return None;
            }
            Sample::Unavailable => {
                // Keep the drag alive. The same event can still move it by cells.
                self.cancel();
                return None;
            }
            Sample::Released => {
                self.cancel();
                return Some(vec![Action::SetDragState(None)]);
            }
        };
        // The first X11 reply can arrive with a terminal drag already
        // in progress. There is no native origin to measure that move from.
        if self.anchor.is_none() && from_terminal && row != drag.row {
            self.cancel();
            return None;
        }
        let anchor = self
            .anchor
            .get_or_insert_with(|| Anchor::new(drag.offset, drag.row, y));
        let delta = anchor.displacement(row, y, &mut self.height, from_terminal);
        Some(drag.precise(state, row, anchor.start, delta))
    }

    pub fn poll(&mut self, state: &AppState) -> Vec<Action> {
        let Some((_, due)) = &mut self.local else {
            return vec![];
        };
        if *due > state.now() {
            return vec![];
        }
        *due = state.now() + SAMPLE_PERIOD;
        if let Some(DragState::Scrollbar(drag)) = state.drag_state {
            self.sample(state, drag.row, false).unwrap_or_default()
        } else {
            self.cancel();
            vec![]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{TestSession, snapshot};
    use crate::widgets::scrollbar::ScrollTarget;
    use crossterm::event::KeyModifiers;

    const CELL: CellPixelSize = CellPixelSize {
        width: 9,
        height: 24,
    };

    #[test]
    fn scrollbar_selects_input_by_transport_and_available_metrics() {
        let choose = |vars: &[(&str, &str)], size, vt, probed| {
            Mode::choose(
                |key| {
                    vars.iter()
                        .find(|(k, _)| *k == key)
                        .map(|(_, v)| v.to_string())
                },
                size,
                vt,
                probed,
            )
        };
        let kitty = [("TERM", "xterm-kitty")];
        assert_eq!(choose(&kitty, Some(CELL), true, true), Mode::Sgr(CELL));
        // Unverified env (e.g. inherited KITTY_WINDOW_ID in a non-1016 terminal) must not enable SGR.
        assert_eq!(choose(&kitty, Some(CELL), true, false), Mode::Native);
        assert_eq!(choose(&kitty, None, true, true), Mode::Native);
        assert_eq!(choose(&kitty, Some(CELL), false, true), Mode::Native);
        for extra in ["TMUX", "STY", "ZELLIJ"] {
            assert_eq!(
                choose(&[kitty[0], (extra, "1")], Some(CELL), true, true),
                Mode::Cells
            );
        }
        assert_eq!(
            choose(
                &[("TERM_PROGRAM", "WezTerm"), ("SSH_TTY", "tty")],
                Some(CELL),
                true,
                true
            ),
            Mode::Sgr(CELL)
        );
        assert_eq!(
            choose(
                &[("TERM_PROGRAM", "WezTerm"), ("SSH_TTY", "tty")],
                Some(CELL),
                true,
                false
            ),
            Mode::Cells
        );
        assert_eq!(
            choose(&[("SSH_TTY", "tty")], Some(CELL), true, true),
            Mode::Cells
        );
        assert_eq!(
            choose(&[("WAYLAND_DISPLAY", "wayland-0")], Some(CELL), true, true),
            Mode::Cells
        );
        assert_eq!(
            choose(&[kitty[0], ("JBGIT_MOUSE", "cell")], Some(CELL), true, true),
            Mode::Cells
        );
        assert_eq!(
            choose(&[("JBGIT_MOUSE", "sgr")], Some(CELL), true, false),
            Mode::Sgr(CELL)
        );
        assert_eq!(
            choose(&[("JBGIT_MOUSE", "sgr")], None, true, true),
            Mode::Cells
        );
    }

    #[test]
    fn scrollbar_native_samples_are_continuous_across_cell_boundaries() {
        let mut anchor = Anchor::new(0, 10, -12.);
        let mut height = 20.;
        assert_eq!(anchor.displacement(10, -7., &mut height, true), 0.25);
        assert_eq!(anchor.displacement(11, 0., &mut height, true), 0.6);
        let position = anchor.displacement(12, 24., &mut height, true);
        assert_eq!(height, 22.);
        assert!(position > 1. && position < 2.);
        // Terminal drag events bound sudden jumps to +-1 cell from the reported row.
        assert_eq!(anchor.displacement(12, 400., &mut height, true), 3.);
        // Off-window native polls continue smoothly without clamping to a stale row.
        let off_window = anchor.displacement(12, 620., &mut height, false);
        assert!((off_window - 13.).abs() < 1e-6);
    }

    fn mouse(kind: MouseEventKind, x: u16, y: u16) -> Event {
        Event::Mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        })
    }

    #[test]
    fn scrollbar_sgr_drag_moves_inside_one_cell_and_preserves_other_hits() {
        let mut snap = snapshot();
        let mut commits = (*snap.commits).clone();
        let original = commits.last().unwrap().clone();
        for n in 13..=240 {
            commits.push(jbgit_core::CommitSummary {
                oid: crate::tests::oid(n),
                ..original.clone()
            });
        }
        snap.commits = commits.into();
        let mut ts = TestSession::with_snapshot(snap);
        ts.render(120, 16);
        let bar = ts
            .state()
            .hit_registry
            .scrollbar(ScrollTarget::Log)
            .unwrap();
        let x = bar.track.x * CELL.width + 4;
        let y = bar.track.y * CELL.height + 1;
        let mut input = Input::new(Mode::Sgr(CELL), Some(CELL));
        let mut send = |ts: &mut TestSession, kind, py| {
            let actions = input.route(mouse(kind, x, py), ts.state());
            ts.dispatch_many(actions);
        };
        send(&mut ts, MouseEventKind::Down(MouseButton::Left), y);
        let mut last = 0;
        for dy in [3, 6, 9, 12] {
            send(&mut ts, MouseEventKind::Drag(MouseButton::Left), y + dy);
            ts.render(120, 16);
            let off = ts.state().log.graph.scroll_offset;
            assert!(off > last && off < bar.offset_at(bar.track.y + 1, 0));
            let current = ts
                .state()
                .hit_registry
                .scrollbar(ScrollTarget::Log)
                .unwrap();
            assert_eq!(current.top_units, u32::from(dy) * 1024 / 24);
            last = off;
        }
        send(&mut ts, MouseEventKind::Up(MouseButton::Left), y + 6);
        let final_offset = ts.state().log.graph.scroll_offset;
        assert!(final_offset > 0 && final_offset < last);
        assert!(ts.state().drag_state.is_none());
        ts.advance_by(Duration::from_millis(200));
        assert_eq!(ts.state().log.graph.scroll_offset, final_offset);
        let wheel = input.route(mouse(MouseEventKind::ScrollDown, x - 9, y), ts.state());
        ts.dispatch_many(wheel);
        assert_eq!(ts.state().log.graph.scroll_offset, final_offset + 1);

        // Scrolling wheel or right-clicking mid-drag cancels the active scrollbar drag.
        let down = input.route(
            mouse(MouseEventKind::Down(MouseButton::Left), x, y),
            ts.state(),
        );
        ts.dispatch_many(down);
        assert!(matches!(
            ts.state().drag_state,
            Some(DragState::Scrollbar(_))
        ));
        let cancel_actions = input.route(mouse(MouseEventKind::ScrollDown, x - 9, y), ts.state());
        assert!(matches!(
            cancel_actions.first(),
            Some(Action::SetDragState(None))
        ));
        ts.dispatch_many(cancel_actions);
        assert!(ts.state().drag_state.is_none());
    }

    #[test]
    fn scrollbar_native_poll_falls_back_on_failure_and_stops_on_release() {
        let mut snap = snapshot();
        let mut commits = (*snap.commits).clone();
        let original = commits.last().unwrap().clone();
        for n in 13..=120 {
            commits.push(jbgit_core::CommitSummary {
                oid: crate::tests::oid(n),
                ..original.clone()
            });
        }
        snap.commits = commits.into();
        let mut ts = TestSession::with_snapshot(snap);
        ts.render(120, 16);
        let bar = ts
            .state()
            .hit_registry
            .scrollbar(ScrollTarget::Log)
            .unwrap();
        let mut input = Input::new(Mode::Native, None);
        let down = input.route(
            mouse(
                MouseEventKind::Down(MouseButton::Left),
                bar.track.x,
                bar.track.y,
            ),
            ts.state(),
        );
        ts.dispatch_many(down);
        assert!(matches!(
            ts.state().drag_state,
            Some(DragState::Scrollbar(_))
        ));
        // A failed sampler must hand the active drag to ordinary terminal events.
        input.local = Some((Pointer::Simulated(Sample::Unavailable), ts.now()));
        let actions = input.poll(ts.state());
        ts.dispatch_many(actions);
        assert!(input.deadline().is_none());
        assert!(matches!(
            ts.state().drag_state,
            Some(DragState::Scrollbar(_))
        ));
        // An initial position that arrives after moving has no valid origin.
        input.local = Some((Pointer::Simulated(Sample::Pressed(300.)), ts.now()));
        let drag = input.route(
            mouse(
                MouseEventKind::Drag(MouseButton::Left),
                bar.track.x,
                bar.track.bottom() - 1,
            ),
            ts.state(),
        );
        ts.dispatch_many(drag);
        assert!(ts.state().log.graph.scroll_offset > 0);

        // Simulate an active native sampler whose button was released outside the terminal.
        input.local = Some((Pointer::Simulated(Sample::Released), ts.now()));
        let actions = input.poll(ts.state());
        assert!(
            matches!(actions.as_slice(), [Action::SetDragState(None)]),
            "expected poll to clear drag state on off-window release, got {actions:?}"
        );
        ts.dispatch_many(actions);
        assert!(ts.state().drag_state.is_none());
        assert!(input.deadline().is_none());
    }
}
