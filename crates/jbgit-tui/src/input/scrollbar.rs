use std::time::{Duration, Instant};

use crate::app::{Action, AppState, ChangesHost, DragState, ModalLayer, ScrollPane};
use crate::hit_test::HitTarget;
use crate::tree_browser::TreeBrowserAction;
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
    use ScrollPane as P;
    use ScrollTarget as T;
    match target {
        T::Pane(pane) => match pane {
            P::ConsoleOutput => Some(state.console.output_scroll()),
            P::LogDiff => Some(state.log.details.diff.scroll.offset()),
            P::LogDetails => Some(state.log.details.details_scroll.offset()),
            P::StashDiff => Some(state.stash.diff().scroll.offset()),
            P::StageDiff => Some(state.stage_workbench.diff_scroll().offset()),
            P::FileHistoryDiff => state
                .modal_stack
                .file_history()
                .map(|fh| fh.diff.scroll.offset()),
            P::FileHistoryBlob => state
                .modal_stack
                .file_history()
                .map(|fh| fh.repo_version_scroll.offset()),
            P::Annotate => state.modal_stack.annotate().map(|a| a.scroll.offset()),
            P::AnnotateDiff => state.modal_stack.annotate().map(|a| a.diff.scroll.offset()),
            P::PushCommits => state
                .modal_stack
                .push_dialog()
                .map(|pd| pd.commit_scroll.offset()),
            P::PushFiles => state
                .modal_stack
                .push_dialog()
                .map(|pd| pd.file_scroll.offset()),
            P::PushDiff => state
                .modal_stack
                .push_dialog()
                .map(|pd| pd.diff.scroll.offset()),
            P::ConflictMerge => state
                .modal_stack
                .conflict_merge()
                .map(|cm| cm.scroll.offset()),
            P::ConflictQueue => state
                .modal_stack
                .conflict_queue()
                .map(|cq| cq.scroll.offset()),
            P::TreeBrowserList => state
                .modal_stack
                .tree_browser()
                .map(|tb| tb.scroll.offset()),
            P::TreeBrowserPreview => state
                .modal_stack
                .tree_browser()
                .map(|tb| tb.preview_scroll.offset()),
            P::TreeBrowserSearch => state
                .modal_stack
                .tree_browser()
                .map(|tb| tb.search_scroll.offset()),
            P::ApplyPatch => state.modal_stack.apply_patch().map(|ap| ap.scroll.offset()),
            P::ApplyPatchPreview => state
                .modal_stack
                .apply_patch()
                .map(|ap| ap.preview_scroll.offset()),
            P::Worktrees => state.modal_stack.iter().rev().find_map(|l| match l {
                ModalLayer::Worktrees(ws) => Some(ws.scroll.offset()),
                _ => None,
            }),
            P::RepoSwitcher => state.modal_stack.iter().rev().find_map(|l| match l {
                ModalLayer::RepoSwitcher(rs) => Some(rs.scroll.offset()),
                _ => None,
            }),
            P::Remotes => state.modal_stack.iter().rev().find_map(|l| match l {
                ModalLayer::Remotes(rs) => Some(rs.scroll.offset()),
                _ => None,
            }),
            P::RebaseDiff => state.modal_stack.iter().rev().find_map(|l| match l {
                ModalLayer::Dialog(d) => match d.as_ref() {
                    crate::dialogs::Dialog::RebaseTodo(r) => Some(r.diff_scroll.offset()),
                    _ => None,
                },
                _ => None,
            }),
            P::CommitMessageModal => state.modal_stack.iter().rev().find_map(|l| match l {
                ModalLayer::CommitMessage { scroll, .. } => Some(scroll.offset()),
                _ => None,
            }),
            P::ReflogDiff => state.modal_stack.reflog().map(|rf| rf.diff.scroll.offset()),
            P::BranchCleanup => state.modal_stack.iter().rev().find_map(|l| match l {
                ModalLayer::BranchCleanup(bc) => Some(bc.scroll.offset()),
                _ => None,
            }),
            P::ConflictEditor => state
                .modal_stack
                .conflict_merge()
                .and_then(|cm| cm.inline_editor.as_ref())
                .map(|ed| ed.v_scroll),
        },
        T::CommitEditor => Some(state.stage_workbench.editor().scroll_row),
        T::Log => Some(state.log.graph.scroll_offset),
        T::Message => match state.modal_stack.last() {
            Some(ModalLayer::Dialog(d)) => match d.as_ref() {
                crate::dialogs::Dialog::Message(msg) => msg.scroll,
                _ => None,
            },
            _ => None,
        },
        T::ConflictEditor => state
            .modal_stack
            .conflict_merge()
            .and_then(|cm| cm.inline_editor.as_ref())
            .map(|ed| ed.v_scroll),
        _ => state.list_offsets.get(&target).copied(),
    }
}

// A thumb in a selection-driven list moves the lead row without activating it.
// Lists with persistent viewports reveal the nearer edge in the travel direction.
pub(super) fn jump(
    state: &AppState,
    target: ScrollTarget,
    bar: VerticalScrollbar,
    offset: usize,
) -> Vec<Action> {
    use ScrollPane as P;
    use ScrollTarget as T;
    let prev = live_offset(state, target).unwrap_or(bar.offset);
    if offset == prev {
        return Vec::new();
    }
    let last = offset + bar.page - 1;
    let edge = if offset < prev { offset } else { last };
    let index = if offset == 0 { 0 } else { last };
    let action = match target {
        T::Pane(pane) => match pane {
            P::TreeBrowserList => Action::TreeBrowser(TreeBrowserAction::SelectPreserveFocus(edge)),
            P::TreeBrowserSearch => Action::TreeBrowser(TreeBrowserAction::SearchSelect(edge)),
            P::ApplyPatch => Action::ApplyPatch(
                crate::patch_view::ApplyPatchAction::SelectPreserveFocus(edge),
            ),
            P::ConflictQueue => Action::ConflictQueueSelect(edge),
            P::PushCommits => Action::PushSelectCommit(edge),
            P::PushFiles => Action::PushSelectFile(edge),
            P::BranchCleanup => Action::BranchCleanupSelect(edge),
            P::Worktrees => Action::WorktreesSelect(edge),
            P::Remotes => Action::RemotesSelect(edge),
            P::RepoSwitcher => {
                let Some(ModalLayer::RepoSwitcher(rs)) = state.modal_stack.last() else {
                    return vec![];
                };
                let visible = rs.visible();
                let divider = rs.shows_divider(&visible).then(|| {
                    visible
                        .iter()
                        .take_while(|&&i| rs.items[i].source.is_project_local())
                        .count()
                });
                let selected = edge
                    - usize::from(
                        divider
                            .is_some_and(|d| edge > d || (edge == d && edge > 0 && offset < prev)),
                    );
                Action::RepoSwitcherSetState {
                    query: rs.query.clone(),
                    selected,
                }
            }
            _ => Action::ScrollPaneTo(pane, offset),
        },
        T::CommitEditor => Action::CommitEditorScrollTo(offset),
        T::Stage => Action::SelectCommitStageRow(index),
        T::Log => {
            let selected = state.log.graph.selected_idx;
            let row = if offset == 0 || offset == bar.max_scroll {
                index
            } else {
                offset + selected.saturating_sub(prev).min(bar.page - 1)
            };
            Action::SelectLogRow(row)
        }
        T::Branches => Action::SelectBranchRow(index),
        T::Changes => Action::ChangesSelect(ChangesHost::Log, index),
        T::Stashes => Action::StashSelect(index),
        T::StashChanges => Action::ChangesSelect(ChangesHost::Stash, index),
        T::Commands => Action::SelectConsoleRow(index),
        T::History => Action::FileHistorySelect {
            idx: index,
            extend: false,
        },
        T::Affected => Action::FileHistoryAffectedSelect(index),
        T::Reflog => Action::ReflogSelect(index),
        T::ReflogChanges => Action::ReflogChangesSelect(index),
        T::Popup => {
            let selected = match state.modal_stack.last() {
                Some(ModalLayer::BranchesPopup { query, .. }) => nearest(
                    &crate::branches_popup::build_popup_rows(state, query),
                    index,
                    |r| r.selectable(),
                ),
                Some(ModalLayer::ShortcutsHelp { query, .. }) => {
                    nearest(&crate::keymap::build_help_rows(state, query), index, |r| {
                        r.is_selectable()
                    })
                }
                _ => Some(index),
            };
            let Some(idx) = selected else { return vec![] };
            Action::PopupSelectCandidate(idx)
        }
        T::Menu(depth) => {
            let Some(ModalLayer::ContextMenu {
                items,
                depth: active,
                ..
            }) = state.modal_stack.last()
            else {
                return vec![];
            };
            if depth != *active {
                return vec![];
            }
            let Some(idx) = nearest(items, index, |i| !i.is_separator()) else {
                return vec![];
            };
            Action::ContextMenuSetSelected { depth, idx }
        }
        T::Links => {
            let Some(ModalLayer::CommitLinks { selected, .. }) = state.modal_stack.last() else {
                return vec![];
            };
            Action::MoveCommitLink(index as isize - *selected as isize)
        }
        T::Completion | T::RemotePicker => {
            let Some(pd) = state.modal_stack.push_dialog() else {
                return vec![];
            };
            if target == T::Completion {
                Action::PushEditTargetMoveCompletion(
                    index as isize - pd.completion_selected as isize,
                )
            } else {
                Action::PushMoveRemotePicker(index as isize - pd.remote_idx as isize)
            }
        }
        T::RebaseEntries => Action::DialogSelectOption {
            idx: index,
            confirm: false,
        },
        T::RebaseFiles => Action::RebaseSelectFile(index),
        T::Message => Action::ScrollMessageTo(offset),
        T::ConflictEditor => Action::ScrollConflictEditorTo(offset),
    };
    if target == T::Log || state.list_offsets.contains_key(&target) {
        vec![Action::SetListOffset(target, offset), action]
    } else {
        vec![action]
    }
}

fn nearest<T>(rows: &[T], index: usize, selectable: impl Fn(&T) -> bool) -> Option<usize> {
    (index..rows.len())
        .chain((0..index.min(rows.len())).rev())
        .find(|&i| selectable(&rows[i]))
}
