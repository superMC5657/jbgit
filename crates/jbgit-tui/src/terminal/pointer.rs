//! Only the input adapter sees desktop or SGR pixels. All ordinary hits stay
//! in the terminal's zero-based character grid.
use std::time::{Duration, Instant};

use crossterm::event::{Event, MouseButton, MouseEvent, MouseEventKind};

use super::native::Pointer;
use crate::app::{Action, AppState, DragState};
use crate::graph::renderer::CellPixelSize;
use crate::input::route_terminal_event;

const SAMPLE_PERIOD: Duration = Duration::from_millis(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Cells,
    Sgr(CellPixelSize),
    Native,
}

impl Mode {
    pub(super) fn detect(cell: Option<CellPixelSize>) -> Self {
        Self::choose(|key| std::env::var(key).ok(), cell, cfg!(unix))
    }

    // No extra reader or terminal queries competing with EventStream on stdin.
    fn choose(
        env: impl Fn(&str) -> Option<String>,
        cell: Option<CellPixelSize>,
        vt_input: bool,
    ) -> Self {
        let pref = env("JBGIT_MOUSE").unwrap_or_default();
        let term = env("TERM").unwrap_or_default();
        let program = env("TERM_PROGRAM").unwrap_or_default();
        let mux = env("TMUX").is_some()
            || env("STY").is_some()
            || env("ZELLIJ").is_some()
            || term.starts_with("screen")
            || term.starts_with("tmux");
        if pref == "cell" || mux {
            return Self::Cells;
        }
        let pixel_terminal = matches!(term.as_str(), "xterm-kitty" | "xterm-ghostty")
            || matches!(program.as_str(), "WezTerm" | "ghostty")
            || env("KITTY_WINDOW_ID").is_some()
            || env("XTERM_VERSION").is_some_and(|v| {
                v.split_once('(')
                    .and_then(|(_, s)| s.strip_suffix(')'))
                    .and_then(|s| s.parse::<u32>().ok())
                    .is_some_and(|n| n >= 359)
            });
        if vt_input
            && pref != "native"
            && (pixel_terminal || pref == "sgr")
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

#[derive(Debug)]
struct Anchor {
    start: usize,
    row: u16,
    y: f64,
    last_boundary: Option<(u16, f64)>,
}

impl Anchor {
    // Windows console events carry no font metrics. Measure the distance
    // between successive row crossings, skipping the partial starting cell.
    fn displacement(&mut self, row: u16, y: f64, height: &mut f64) -> f64 {
        let rows = f64::from(row) - f64::from(self.row);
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
        // The terminal row remains authoritative across DPI changes and if
        // the window moves. Keep at most a single cell of fine displacement.
        // A native sample can precede the terminal event crossing that row.
        // Never reset the origin based on a delayed terminal report.
        ((y - self.y) / *height).clamp(rows - 1., rows + 1.)
    }
}

pub(crate) struct Input {
    mode: Mode,
    height: f64,
    anchor: Option<Anchor>,
    local: Option<(Pointer, Instant)>,
}

impl Input {
    pub(super) fn new(mode: Mode, cell: Option<CellPixelSize>) -> Self {
        Self {
            mode,
            height: cell.map_or(20., |s| f64::from(s.height)),
            anchor: None,
            local: None,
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
                        self.anchor = Some(Anchor {
                            start: drag.offset,
                            row,
                            y,
                            last_boundary: None,
                        });
                    } else if self.mode == Mode::Native
                        && let Some(pointer) = Pointer::start()
                    {
                        self.anchor = pointer.sample().map(|y| Anchor {
                            start: drag.offset,
                            row,
                            y,
                            last_boundary: None,
                        });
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
                    let mut actions = drag.precise(state, row, anchor.start, y - anchor.y);
                    if release {
                        actions.push(Action::SetDragState(None));
                    }
                    actions
                } else if !release && let Some(actions) = self.sample(state, row) {
                    actions
                } else {
                    route_terminal_event(&event, state)
                };
                if release {
                    self.cancel();
                }
                actions
            }
            _ => route_terminal_event(&event, state),
        }
    }

    fn sample(&mut self, state: &AppState, row: u16) -> Option<Vec<Action>> {
        let (pointer, _) = self.local.as_ref()?;
        let Some(DragState::Scrollbar(drag)) = state.drag_state else {
            self.cancel();
            return None;
        };
        let Some(y) = pointer.sample() else {
            #[cfg(target_os = "linux")]
            if pointer.starting() {
                return None;
            }
            self.cancel();
            return None;
        };
        let anchor = self.anchor.get_or_insert(Anchor {
            start: drag.offset,
            row: drag.row,
            y,
            last_boundary: None,
        });
        let delta = anchor.displacement(row, y, &mut self.height);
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
            self.sample(state, drag.row).unwrap_or_default()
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
        let choose = |vars: &[(&str, &str)], size, vt| {
            Mode::choose(
                |key| {
                    vars.iter()
                        .find(|(k, _)| *k == key)
                        .map(|(_, v)| v.to_string())
                },
                size,
                vt,
            )
        };
        let kitty = [("TERM", "xterm-kitty")];
        assert_eq!(choose(&kitty, Some(CELL), true), Mode::Sgr(CELL));
        assert_eq!(choose(&kitty, None, true), Mode::Native);
        assert_eq!(choose(&kitty, Some(CELL), false), Mode::Native);
        for extra in ["TMUX", "STY", "ZELLIJ"] {
            assert_eq!(
                choose(&[kitty[0], (extra, "1")], Some(CELL), true),
                Mode::Cells
            );
        }
        assert_eq!(
            choose(
                &[("TERM_PROGRAM", "WezTerm"), ("SSH_TTY", "tty")],
                Some(CELL),
                true
            ),
            Mode::Sgr(CELL)
        );
        assert_eq!(choose(&[("SSH_TTY", "tty")], Some(CELL), true), Mode::Cells);
        assert_eq!(
            choose(&[("WAYLAND_DISPLAY", "wayland-0")], Some(CELL), true),
            Mode::Cells
        );
        assert_eq!(
            choose(&[kitty[0], ("JBGIT_MOUSE", "cell")], Some(CELL), true),
            Mode::Cells
        );
        assert_eq!(choose(&[("JBGIT_MOUSE", "sgr")], None, true), Mode::Cells);
    }

    #[test]
    fn scrollbar_native_samples_are_continuous_across_cell_boundaries() {
        let mut anchor = Anchor {
            start: 0,
            row: 10,
            y: -12.,
            last_boundary: None,
        };
        let mut height = 20.;
        assert_eq!(anchor.displacement(10, -7., &mut height), 0.25);
        assert_eq!(anchor.displacement(11, 0., &mut height), 0.6);
        let position = anchor.displacement(12, 24., &mut height);
        assert_eq!(height, 22.);
        assert!(position > 1. && position < 2.);
        assert_eq!(anchor.displacement(12, 400., &mut height), 3.);
        assert_eq!(anchor.displacement(10, -12., &mut height), 0.);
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
    }
}
