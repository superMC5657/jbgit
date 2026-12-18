use std::time::{Duration, Instant};

use crate::app::{Action, AppState, DragState};
use crate::hit_test::HitTarget;
use crate::widgets::scrollbar::{ScrollMotion, ScrollTarget, ScrollbarDrag, VerticalScrollbar};

const FRAME_INTERVAL: Duration = Duration::from_millis(12);

impl ScrollbarDrag {
    // Recheck ownership on every frame. A shallow Log banner may change the
    // track height, but a different pane or overlay must never inherit the drag.
    fn current_bar(self, state: &AppState) -> Option<VerticalScrollbar> {
        let track = self.bar.track;
        let region = state.hit_registry.hit_test(track.x, track.y)?;
        let HitTarget::Scrollbar(owner, mut bar) = region.target else {
            return None;
        };
        if owner != self.target
            || bar.track.x != track.x
            || bar.track.y != track.y
            || bar.track.height <= 1
        {
            return None;
        }
        // Selection-driven lists only publish their offset on repaint.
        bar.offset = self.offset.min(bar.max_scroll);
        Some(bar)
    }

    pub(super) fn move_to(mut self, state: &AppState, row: u16) -> Vec<Action> {
        if row == self.row {
            return Vec::new();
        }
        let Some(bar) = self.current_bar(state) else {
            return vec![Action::SetDragState(None)];
        };
        let destination = self.destination(bar, row);
        let distance = self.offset.abs_diff(destination);
        // Interpolate the gaps between terminal cells over a handful of frames.
        // A single sweep across most of the track is an explicit seek.
        let seek = row.abs_diff(self.row) > bar.track.height / 2;
        self.row = row;
        self.top = None;
        let now = state.now();
        let first = if seek {
            distance
        } else {
            distance.div_ceil(6).min(bar.page.div_ceil(4))
        };
        let next = self.offset.abs_diff(destination).saturating_sub(first);
        let offset = if self.offset < destination {
            destination - next
        } else {
            destination + next
        };
        self.motion = (offset != destination).then_some(ScrollMotion {
            from: offset,
            destination,
            started: now,
            due: self.motion.map_or(now + FRAME_INTERVAL, |m| m.due),
        });
        self.apply(state, bar, offset)
    }

    pub(crate) fn advance(mut self, state: &AppState, now: Instant) -> Vec<Action> {
        let Some(bar) = self.current_bar(state) else {
            return vec![Action::SetDragState(None)];
        };
        let Some(mut motion) = self.motion else {
            return Vec::new();
        };
        // Use elapsed time rather than a frame counter. A slow redraw skips
        // missed samples instead of accumulating latency behind the pointer.
        let elapsed = now.saturating_duration_since(motion.started).as_secs_f64();
        let t = (elapsed / 0.060).min(1.0);
        let to = motion.destination.min(bar.max_scroll);
        let offset = if t >= 1.0 {
            to
        } else {
            (motion.from as f64 * (1. - t) + to as f64 * t).round() as usize
        };
        motion.due = now + FRAME_INTERVAL;
        self.motion = (offset != to).then_some(motion);
        self.apply(state, bar, offset)
    }

    /// Native and SGR samples already have sub-cell precision. Follow the
    /// pointer directly, with no smoothing delay or quantization of the thumb.
    pub(crate) fn precise(
        mut self,
        state: &AppState,
        row: u16,
        start: usize,
        delta: f64,
    ) -> Vec<Action> {
        let Some(bar) = self.current_bar(state) else {
            return vec![Action::SetDragState(None)];
        };
        let travel = bar.travel();
        let top = (travel * start as f64 / self.bar.max_scroll as f64 + delta).clamp(0., travel);
        let offset = ((top / travel * bar.max_scroll as f64).round() as usize).min(bar.max_scroll);
        if self.top == Some(top) && self.row == row && self.offset == offset {
            return vec![];
        }
        self.top = Some(top);
        self.row = row;
        self.motion = None;
        self.apply(state, bar, offset)
    }

    fn apply(mut self, state: &AppState, bar: VerticalScrollbar, offset: usize) -> Vec<Action> {
        self.offset = offset.min(bar.max_scroll);
        let mut actions = jump(state, self.target, bar, self.offset);
        actions.push(Action::SetDragState(Some(DragState::Scrollbar(self))));
        actions
    }

    pub(super) fn release(self, state: &AppState, row: u16) -> Vec<Action> {
        let mut actions = Vec::new();
        if (row != self.row || self.motion.is_some())
            && let Some(bar) = self.current_bar(state)
        {
            actions = jump(state, self.target, bar, self.destination(bar, row));
        }
        actions.push(Action::SetDragState(None));
        actions
    }
}

pub(super) fn live_offset(state: &AppState, target: ScrollTarget) -> Option<usize> {
    state.scroll_offset(target)
}

/// Scrolls the target's viewport directly without altering selection, focus,
/// multi-selection, or linked preview state.
pub(super) fn jump(
    state: &AppState,
    target: ScrollTarget,
    bar: VerticalScrollbar,
    offset: usize,
) -> Vec<Action> {
    let prev = live_offset(state, target).unwrap_or(bar.offset);
    if offset == prev {
        return Vec::new();
    }
    let action = match target {
        ScrollTarget::Pane(pane) => Action::ScrollPaneTo(pane, offset),
        ScrollTarget::CommitEditor => Action::CommitEditorScrollTo(offset),
        ScrollTarget::Message => Action::ScrollMessageTo(offset),
        _ => Action::ScrollListViewport(target, offset),
    };
    vec![action]
}
