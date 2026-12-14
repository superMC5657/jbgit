use std::time::Instant;

use jbgit_core::{PaneId, WorkspaceTab};

use crate::log_view::DETAILS_DEBOUNCE;

use crate::app::{Action, AppState, DiffScope, Effect, ModalLayer, ScrollPane};

impl AppState {
    pub(super) fn dispatch_reflog_action(
        &mut self,
        action: &Action,
        effects: &mut Vec<Effect>,
    ) -> bool {
        match action {
            Action::OpenReflog(ref_name) => {
                let ref_name = if ref_name.trim().is_empty() {
                    "HEAD".to_string()
                } else {
                    ref_name.trim().to_string()
                };
                let state = crate::log_view::ReflogState::from_log_diff(
                    ref_name,
                    &self.log.details.diff,
                    self.config.jbgit.log.group_changes_by_dir,
                );
                let key = state.key.clone();
                self.blur_active_pane(false);
                self.modal_stack.dismiss_context_menus();
                self.modal_stack.open_reflog(state);
                effects.push(Effect::RequestReflog(key));
            }
            Action::CloseReflog => {
                self.modal_stack.close_reflog();
            }
            Action::ReflogFocus(focus) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.focus = *focus;
                }
            }
            Action::ReflogCycleFocus(reverse) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.focus = if *reverse {
                        rf.focus.prev()
                    } else {
                        rf.focus.next()
                    };
                }
            }
            Action::ReflogMove(delta) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.move_selection(*delta);
                }
            }
            Action::ReflogSelect(idx) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.select_row(*idx);
                }
            }
            Action::ReflogChangesMove(delta) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.changes.move_selection(*delta, &self.diff_caches);
                    rf.diff.reset_view_offsets();
                }
            }
            Action::ReflogChangesSelect(idx) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.changes.select_row(*idx, &self.diff_caches);
                    rf.diff.reset_view_offsets();
                }
            }
            Action::ReflogDiffScroll(delta) => {
                self.scroll_pane(ScrollPane::ReflogDiff, *delta);
            }
            Action::ReflogToggleSideBySide => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.diff.toggle_side_by_side();
                }
            }
            Action::ReflogCycleContext => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.diff.cycle_context();
                }
            }
            Action::DiffJumpHunk(DiffScope::Reflog, delta) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    let diff = rf
                        .desired_diff_key(&self.diff_caches)
                        .and_then(|k| self.diff_caches.peek_diff(&k));
                    rf.diff.jump_hunk(*delta, diff);
                }
            }
            Action::DiffCycleWhitespace(DiffScope::Reflog) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.diff.cycle_whitespace();
                }
            }
            Action::DiffToggleSoftWrap(DiffScope::Reflog) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.diff.toggle_soft_wrap();
                }
            }
            Action::DiffScrollHoriz(DiffScope::Reflog, delta) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.diff.scroll_horiz(*delta);
                }
            }
            Action::DiffSearchOpen(DiffScope::Reflog) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.diff.search.open();
                }
            }
            Action::DiffSearchChar(DiffScope::Reflog, ch) => {
                let tab_size = self.config.jbgit.diff.tab_size;
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.diff.search.push_char(*ch);
                    let diff = rf
                        .desired_diff_key(&self.diff_caches)
                        .and_then(|k| self.diff_caches.peek_diff(&k).cloned());
                    rf.diff.refresh_search(diff.as_ref(), tab_size);
                }
            }
            Action::DiffSearchBackspace(DiffScope::Reflog) => {
                let tab_size = self.config.jbgit.diff.tab_size;
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.diff.search.backspace();
                    let diff = rf
                        .desired_diff_key(&self.diff_caches)
                        .and_then(|k| self.diff_caches.peek_diff(&k).cloned());
                    rf.diff.refresh_search(diff.as_ref(), tab_size);
                }
            }
            Action::DiffSearchClear(DiffScope::Reflog) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.diff.search.clear_query();
                }
            }
            Action::DiffSearchConfirm(DiffScope::Reflog) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.diff.search.finish_editing();
                }
            }
            Action::DiffSearchClose(DiffScope::Reflog) => {
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    rf.diff.search.close();
                }
            }
            Action::DiffSearchJump {
                scope: DiffScope::Reflog,
                delta,
                wrap,
            } => {
                let tab_size = self.config.jbgit.diff.tab_size;
                if let Some(rf) = self.modal_stack.reflog_mut() {
                    let diff = rf
                        .desired_diff_key(&self.diff_caches)
                        .and_then(|k| self.diff_caches.peek_diff(&k).cloned());
                    rf.diff.jump_search(*delta, *wrap, diff.as_ref(), tab_size);
                }
            }
            Action::ReflogLoadMore => {
                if let Some(rf) = self.modal_stack.reflog_mut()
                    && !rf.loading
                    && rf.has_more()
                {
                    let key = rf.load_more();
                    effects.push(Effect::RequestReflog(key));
                }
            }
            Action::ReflogCheckoutSelected => {
                if let Some(entry) = self
                    .modal_stack
                    .reflog()
                    .and_then(|rf| rf.selected_entry().cloned())
                {
                    self.modal_stack.close_reflog();
                    effects.extend(self.dispatch(Action::RunGitOp(jbgit_core::GitOp::Checkout {
                        target: entry.oid.to_string(),
                        detach: true,
                    })));
                }
            }
            Action::ReflogNewBranchSelected => {
                if let Some(entry) = self
                    .modal_stack
                    .reflog()
                    .and_then(|rf| rf.selected_entry().cloned())
                {
                    let existing: Vec<String> = self
                        .repo_snapshot
                        .as_deref()
                        .map(|s| {
                            s.refs
                                .iter()
                                .filter(|r| r.kind == jbgit_core::RefKind::LocalBranch)
                                .map(|r| r.name.clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    let short = entry.oid.short();
                    let dlg = crate::dialogs::new_branch_dialog(
                        &entry.oid.to_string(),
                        &short,
                        existing,
                        "",
                        &self.i18n,
                    );
                    self.push_modal(ModalLayer::Dialog(Box::new(dlg)));
                }
            }
            Action::ReflogCherryPickSelected => {
                if let Some(entry) = self
                    .modal_stack
                    .reflog()
                    .and_then(|rf| rf.selected_entry().cloned())
                {
                    self.modal_stack.close_reflog();
                    effects.extend(self.dispatch(Action::RunGitOp(
                        jbgit_core::GitOp::CherryPick {
                            oids: vec![entry.oid],
                            no_commit: false,
                            record_origin: false,
                            mainline: None,
                        },
                    )));
                }
            }
            Action::ReflogResetSelected => {
                if let Some(entry) = self
                    .modal_stack
                    .reflog()
                    .and_then(|rf| rf.selected_entry().cloned())
                {
                    let cur = self
                        .repo_snapshot
                        .as_deref()
                        .and_then(|s| s.head_branch.clone())
                        .unwrap_or_else(|| "HEAD".to_string());
                    let dlg =
                        crate::dialogs::reset_dialog(entry.oid, &entry.message, &cur, &self.i18n);
                    self.push_modal(ModalLayer::Dialog(Box::new(dlg)));
                }
            }
            Action::ReflogJumpInLog => {
                if let Some(entry) = self
                    .modal_stack
                    .reflog()
                    .and_then(|rf| rf.selected_entry().cloned())
                {
                    self.modal_stack.close_reflog();
                    self.set_focus(WorkspaceTab::Log, PaneId::LogCommitTable);
                    effects.extend(self.dispatch(Action::JumpToCommit(entry.oid)));
                }
            }
            Action::ReflogCopyHash => {
                if let Some(entry) = self
                    .modal_stack
                    .reflog()
                    .and_then(|rf| rf.selected_entry().cloned())
                {
                    effects.extend(self.dispatch(Action::CopyText(entry.oid.to_string())));
                }
            }
            _ => return false,
        }
        true
    }

    pub fn reconcile_reflog_requests(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        let Some(desired_details) = self
            .modal_stack
            .reflog()
            .and_then(|rf| rf.desired_details_key())
        else {
            return;
        };
        if let Some(rf) = self.modal_stack.reflog_mut() {
            if rf.changes.current_key.as_ref() != Some(&desired_details) {
                rf.changes
                    .set_key(Some(desired_details.clone()), &self.diff_caches, true);
                rf.diff.reset_view_offsets();
            } else {
                rf.changes.try_select_first_file(&self.diff_caches);
            }
        }
        if !self.diff_caches.details.contains(&desired_details)
            && let Some(rf) = self.modal_stack.reflog_mut()
            && rf.details_requested.as_ref() != Some(&desired_details)
        {
            rf.details_requested = Some(desired_details.clone());
            effects.push(Effect::RequestCommitDetails {
                slot: jbgit_core::RequestSlotId::ReflogCommitDetails,
                key: desired_details,
            });
        }

        let desired_diff = self
            .modal_stack
            .reflog()
            .and_then(|rf| rf.desired_diff_key(&self.diff_caches));
        let cached = self.modal_stack.reflog_mut().and_then(|rf| {
            rf.diff
                .reconcile_fetch(desired_diff, &mut self.diff_caches, now, DETAILS_DEBOUNCE)
        });
        if let Some(diff) = cached {
            self.schedule_file_syntax(diff, effects);
        }
    }
}
