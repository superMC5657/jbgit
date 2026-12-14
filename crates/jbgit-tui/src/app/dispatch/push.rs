use std::time::Instant;

use crate::log_view::{DETAILS_DEBOUNCE, PushDialogFocus};

use crate::app::{Action, AppState, DiffScope, Effect, ScrollPane};

impl AppState {
    pub(super) fn dispatch_push_action(
        &mut self,
        action: &Action,
        effects: &mut Vec<Effect>,
    ) -> bool {
        let snap = self.repo_snapshot.clone();
        match action {
            Action::PushFocusNext => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.focus = match pd.focus {
                        PushDialogFocus::Target => PushDialogFocus::Commits,
                        PushDialogFocus::Commits => PushDialogFocus::Files,
                        PushDialogFocus::Files => PushDialogFocus::Target,
                    };
                }
            }
            Action::PushFocusPrev => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.focus = match pd.focus {
                        PushDialogFocus::Target => PushDialogFocus::Files,
                        PushDialogFocus::Commits => PushDialogFocus::Target,
                        PushDialogFocus::Files => PushDialogFocus::Commits,
                    };
                }
            }
            Action::PushSetFocus(focus) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.focus = *focus;
                }
            }
            Action::PushMoveCommit(delta) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    let len = pd.visible_commits().len();
                    if len > 0 {
                        let next = (pd.selected_commit as isize + *delta).clamp(0, len as isize - 1)
                            as usize;
                        if next != pd.selected_commit {
                            pd.selected_commit = next;
                            if let Some(vh) = pd.commit_scroll.viewport_height() {
                                pd.commit_scroll.ensure_visible(next, len, vh);
                            }
                            pd.selected_file = 0;
                            pd.file_scroll.reset();
                            pd.show_diff = false;
                            pd.diff.scroll.reset();
                            pd.diff.pending = None;
                            pd.diff.requested = None;
                        }
                    }
                }
            }
            Action::PushSelectCommit(idx) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    let len = pd.visible_commits().len();
                    if len > 0 {
                        let next = (*idx).min(len - 1);
                        if next != pd.selected_commit {
                            pd.selected_commit = next;
                            if let Some(vh) = pd.commit_scroll.viewport_height() {
                                pd.commit_scroll.ensure_visible(next, len, vh);
                            }
                            pd.selected_file = 0;
                            pd.file_scroll.reset();
                            pd.show_diff = false;
                            pd.diff.scroll.reset();
                            pd.diff.pending = None;
                            pd.diff.requested = None;
                        }
                    }
                }
            }
            Action::PushMoveFile(delta) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    let len = pd.selected_file_changes(&self.diff_caches).len();
                    if len > 0 {
                        let next = (pd.selected_file as isize + *delta).clamp(0, len as isize - 1)
                            as usize;
                        if next != pd.selected_file {
                            pd.selected_file = next;
                            if let Some(vh) = pd.file_scroll.viewport_height() {
                                pd.file_scroll.ensure_visible(next, len, vh);
                            }
                            pd.diff.scroll.reset();
                            pd.diff.pending = None;
                            pd.diff.requested = None;
                        }
                    }
                }
            }
            Action::PushSelectFile(idx) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    let len = pd.selected_file_changes(&self.diff_caches).len();
                    if len > 0 {
                        let next = (*idx).min(len - 1);
                        if next != pd.selected_file {
                            pd.selected_file = next;
                            if let Some(vh) = pd.file_scroll.viewport_height() {
                                pd.file_scroll.ensure_visible(next, len, vh);
                            }
                            pd.diff.scroll.reset();
                            pd.diff.pending = None;
                            pd.diff.requested = None;
                        }
                    }
                }
            }
            Action::PushToggleDiff => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    if pd.show_diff {
                        pd.show_diff = false;
                        pd.diff.pending = None;
                        pd.diff.scroll.reset();
                    } else if !pd.selected_file_changes(&self.diff_caches).is_empty() {
                        pd.show_diff = true;
                        pd.focus = PushDialogFocus::Files;
                        pd.diff.scroll.reset();
                    }
                }
            }
            Action::DiffJumpHunk(DiffScope::Push, delta) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    let diff = pd
                        .desired_diff_key(&self.diff_caches)
                        .and_then(|k| self.diff_caches.peek_diff(&k));
                    pd.diff.jump_hunk(*delta, diff);
                }
            }
            Action::DiffToggleSideBySide(DiffScope::Push) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.diff.toggle_side_by_side();
                }
            }
            Action::DiffCycleContext(DiffScope::Push) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.diff.cycle_context();
                }
            }
            Action::DiffCycleWhitespace(DiffScope::Push) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.diff.cycle_whitespace();
                }
            }
            Action::DiffToggleSoftWrap(DiffScope::Push) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.diff.toggle_soft_wrap();
                }
            }
            Action::DiffScrollHoriz(DiffScope::Push, delta) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.diff.scroll_horiz(*delta);
                }
            }
            Action::DiffSearchOpen(DiffScope::Push) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.diff.search.open();
                }
            }
            Action::DiffSearchChar(DiffScope::Push, ch) => {
                let tab_size = self.config.jbgit.diff.tab_size;
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.diff.search.push_char(*ch);
                    let diff = pd
                        .desired_diff_key(&self.diff_caches)
                        .and_then(|k| self.diff_caches.peek_diff(&k).cloned());
                    pd.diff.refresh_search(diff.as_ref(), tab_size);
                }
            }
            Action::DiffSearchBackspace(DiffScope::Push) => {
                let tab_size = self.config.jbgit.diff.tab_size;
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.diff.search.backspace();
                    let diff = pd
                        .desired_diff_key(&self.diff_caches)
                        .and_then(|k| self.diff_caches.peek_diff(&k).cloned());
                    pd.diff.refresh_search(diff.as_ref(), tab_size);
                }
            }
            Action::DiffSearchClear(DiffScope::Push) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.diff.search.clear_query();
                }
            }
            Action::DiffSearchConfirm(DiffScope::Push) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.diff.search.finish_editing();
                }
            }
            Action::DiffSearchClose(DiffScope::Push) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.diff.search.close();
                }
            }
            Action::DiffSearchJump {
                scope: DiffScope::Push,
                delta,
                wrap,
            } => {
                let tab_size = self.config.jbgit.diff.tab_size;
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    let diff = pd
                        .desired_diff_key(&self.diff_caches)
                        .and_then(|k| self.diff_caches.peek_diff(&k).cloned());
                    pd.diff.jump_search(*delta, *wrap, diff.as_ref(), tab_size);
                }
            }
            Action::DiffScroll(DiffScope::Push, delta) => {
                self.scroll_pane(ScrollPane::PushDiff, *delta);
            }
            Action::PushStartEditTarget => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.start_edit_target();
                }
            }
            Action::PushEditTargetChar(ch) => {
                if !ch.is_control()
                    && let Some(pd) = self.modal_stack.push_dialog_mut()
                    && pd.editing_target
                {
                    pd.push_target_char(*ch);
                }
            }
            Action::PushEditTargetBackspace => {
                if let Some(pd) = self.modal_stack.push_dialog_mut()
                    && pd.editing_target
                {
                    pd.pop_target_char();
                }
            }
            Action::PushEditTargetSelectAll => {
                if let Some(pd) = self.modal_stack.push_dialog_mut()
                    && pd.editing_target
                {
                    pd.select_all_target();
                }
            }
            Action::PushEditTargetClear => {
                if let Some(pd) = self.modal_stack.push_dialog_mut()
                    && pd.editing_target
                {
                    pd.clear_target_draft();
                }
            }
            Action::PushEditTargetMoveCompletion(delta) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut()
                    && pd.editing_target
                {
                    let len = pd.completion_candidates(snap.as_deref()).len();
                    if len > 0 {
                        pd.completion_selected =
                            crate::nav::step_index(pd.completion_selected, len, *delta, false);
                    }
                }
            }
            Action::PushEditTargetAcceptCompletion(opt_idx) => {
                if let Some(pd) = self.modal_stack.push_dialog_mut()
                    && pd.editing_target
                {
                    let cands = pd.completion_candidates(snap.as_deref());
                    let idx = opt_idx.unwrap_or(pd.completion_selected);
                    if let Some(choice) = cands.get(idx) {
                        pd.set_target_draft(choice.clone());
                    }
                }
            }
            Action::PushEditTargetConfirm => {
                enum EditOutcome {
                    Err(String),
                    Reload(jbgit_core::OutgoingKey),
                    Same,
                }
                let outcome = if let Some(pd) = self.modal_stack.push_dialog_mut()
                    && pd.editing_target
                {
                    if let Some(err) = pd.target_validation_error(&self.i18n) {
                        Some(EditOutcome::Err(err))
                    } else {
                        let next_branch = pd.target_draft.trim().to_string();
                        pd.finish_edit_target();
                        if next_branch != pd.remote_branch {
                            pd.remote_branch = next_branch;
                            pd.expected_remote_oid = self
                                .repo_snapshot
                                .as_deref()
                                .and_then(|s| s.remote_branch(pd.remote(), &pd.remote_branch))
                                .map(|r| r.target_oid);
                            pd.loading = true;
                            pd.error = None;
                            pd.outgoing = None;
                            pd.selected_commit = 0;
                            pd.commit_scroll.reset();
                            pd.selected_file = 0;
                            pd.file_scroll.reset();
                            pd.show_diff = false;
                            pd.details_requested = None;
                            pd.details_pending = None;
                            pd.diff.requested = None;
                            pd.diff.pending = None;
                            Some(EditOutcome::Reload(pd.outgoing_key()))
                        } else {
                            Some(EditOutcome::Same)
                        }
                    }
                } else {
                    None
                };
                match outcome {
                    Some(EditOutcome::Err(err)) => {
                        self.status_notice = Some(err);
                    }
                    Some(EditOutcome::Reload(key)) => {
                        effects.push(Effect::RequestOutgoing(key));
                    }
                    _ => {}
                }
            }
            Action::PushEditTargetCancel => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.cancel_edit_target();
                }
            }
            Action::PushToggleRemotePicker => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    if pd.remotes.len() > 1 {
                        pd.picking_remote = !pd.picking_remote;
                        pd.finish_edit_target();
                        pd.focus = PushDialogFocus::Target;
                    } else {
                        pd.picking_remote = false;
                    }
                }
            }
            Action::PushMoveRemotePicker(delta) => {
                let key = if let Some(pd) = self.modal_stack.push_dialog_mut()
                    && pd.picking_remote
                    && pd.remotes.len() > 1
                {
                    let len = pd.remotes.len();
                    let next = crate::nav::step_index(pd.remote_idx, len, *delta, false);
                    if next != pd.remote_idx {
                        let prev_remote = pd.remote().to_string();
                        pd.remote_idx = next;
                        let new_remote = pd.remote().to_string();
                        if let Some(snap) = self.repo_snapshot.as_deref() {
                            let prev_default = snap
                                .remote(&prev_remote)
                                .and_then(|r| {
                                    jbgit_core::resolve_push_refspec_target(
                                        &pd.branch,
                                        &r.push_refspecs,
                                    )
                                })
                                .unwrap_or_else(|| pd.branch.clone());
                            if !pd.is_detached() && pd.remote_branch == prev_default {
                                pd.remote_branch = snap
                                    .remote(&new_remote)
                                    .and_then(|r| {
                                        jbgit_core::resolve_push_refspec_target(
                                            &pd.branch,
                                            &r.push_refspecs,
                                        )
                                    })
                                    .unwrap_or_else(|| pd.branch.clone());
                            }
                            pd.expected_remote_oid = snap
                                .remote_branch(&new_remote, &pd.remote_branch)
                                .map(|r| r.target_oid);
                        }
                        pd.loading = true;
                        pd.error = None;
                        pd.outgoing = None;
                        pd.selected_commit = 0;
                        pd.commit_scroll.reset();
                        pd.selected_file = 0;
                        pd.file_scroll.reset();
                        pd.show_diff = false;
                        pd.details_requested = None;
                        pd.details_pending = None;
                        pd.diff.requested = None;
                        pd.diff.pending = None;
                        Some(pd.outgoing_key())
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(k) = key {
                    effects.push(Effect::RequestOutgoing(k));
                }
            }
            Action::PushSelectRemote(idx) => {
                let key = if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.picking_remote = false;
                    let len = pd.remotes.len();
                    if len > 0 {
                        let next = (*idx).min(len - 1);
                        if next != pd.remote_idx {
                            let prev_remote = pd.remote().to_string();
                            pd.remote_idx = next;
                            let new_remote = pd.remote().to_string();
                            if let Some(snap) = self.repo_snapshot.as_deref() {
                                let prev_default = snap
                                    .remote(&prev_remote)
                                    .and_then(|r| {
                                        jbgit_core::resolve_push_refspec_target(
                                            &pd.branch,
                                            &r.push_refspecs,
                                        )
                                    })
                                    .unwrap_or_else(|| pd.branch.clone());
                                if !pd.is_detached() && pd.remote_branch == prev_default {
                                    pd.remote_branch = snap
                                        .remote(&new_remote)
                                        .and_then(|r| {
                                            jbgit_core::resolve_push_refspec_target(
                                                &pd.branch,
                                                &r.push_refspecs,
                                            )
                                        })
                                        .unwrap_or_else(|| pd.branch.clone());
                                }
                                pd.expected_remote_oid = snap
                                    .remote_branch(&new_remote, &pd.remote_branch)
                                    .map(|r| r.target_oid);
                            }
                            pd.loading = true;
                            pd.error = None;
                            pd.outgoing = None;
                            pd.selected_commit = 0;
                            pd.commit_scroll.reset();
                            pd.selected_file = 0;
                            pd.file_scroll.reset();
                            pd.show_diff = false;
                            pd.details_requested = None;
                            pd.details_pending = None;
                            pd.diff.requested = None;
                            pd.diff.pending = None;
                            Some(pd.outgoing_key())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(k) = key {
                    effects.push(Effect::RequestOutgoing(k));
                }
            }
            Action::PushCycleTags => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.tags = pd.tags.next();
                }
            }
            Action::PushCycleForce => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.force = pd.force.next();
                }
            }
            Action::PushToggleSetUpstream => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    if pd.is_detached() {
                        self.status_notice = Some(
                            self.i18n
                                .t("dialog.push_full.detached_no_upstream")
                                .to_string(),
                        );
                    } else {
                        pd.set_upstream = !pd.set_upstream;
                    }
                }
            }
            Action::PushToggleNoVerify => {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.no_verify = !pd.no_verify;
                }
            }
            Action::PushDefineRemote => {
                let dlg = crate::dialogs::add_remote_dialog(self.snapshot(), &self.i18n);
                self.push_dialog(dlg);
            }
            Action::PushConfirm => {
                if self
                    .modal_stack
                    .push_dialog()
                    .is_some_and(|pd| pd.follow_head)
                    && (self.head_switch_ops_running > 0 || self.awaiting_head_snapshot)
                {
                    self.status_notice =
                        Some(self.i18n.t("dialog.repo_switch.op_running").to_string());
                    return true;
                }
                let check = self.modal_stack.push_dialog().map(|pd| {
                    pd.can_push(&self.config.jbgit.push.protected_branches, &self.i18n)
                        .map(|()| (pd.visible_commits().len(), pd.build_push_op()))
                });
                match check {
                    Some(Ok((expected_count, op))) => {
                        self.last_push_expected_commits = Some(expected_count);
                        self.modal_stack.close_push_dialog();
                        effects.extend(self.dispatch(Action::RunGitOp(op)));
                    }
                    Some(Err(reason)) => {
                        self.status_notice = Some(reason);
                    }
                    None => {}
                }
            }
            Action::PushEscape => {
                enum EscOutcome {
                    CancelEdit,
                    CloseRemote,
                    CloseDiff,
                    CloseModal,
                }
                let outcome = self.modal_stack.push_dialog().map(|pd| {
                    if pd.editing_target {
                        EscOutcome::CancelEdit
                    } else if pd.picking_remote {
                        EscOutcome::CloseRemote
                    } else if pd.show_diff {
                        EscOutcome::CloseDiff
                    } else {
                        EscOutcome::CloseModal
                    }
                });
                match outcome {
                    Some(EscOutcome::CancelEdit) => {
                        if let Some(pd) = self.modal_stack.push_dialog_mut() {
                            pd.cancel_edit_target();
                        }
                    }
                    Some(EscOutcome::CloseRemote) => {
                        if let Some(pd) = self.modal_stack.push_dialog_mut() {
                            pd.picking_remote = false;
                        }
                    }
                    Some(EscOutcome::CloseDiff) => {
                        if let Some(pd) = self.modal_stack.push_dialog_mut() {
                            pd.show_diff = false;
                            pd.diff.pending = None;
                            pd.diff.scroll.reset();
                        }
                    }
                    Some(EscOutcome::CloseModal) | None => {
                        self.modal_stack.close_push_dialog();
                    }
                }
            }
            _ => return false,
        }
        true
    }

    pub fn reconcile_push_dialog_requests(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        let desired_details = match self.modal_stack.push_dialog_mut() {
            Some(pd) => match pd.desired_details_key() {
                Some(k) => Some(k),
                None => {
                    pd.details_pending = None;
                    None
                }
            },
            None => return,
        };
        if let Some(key) = desired_details {
            if self.diff_caches.details.contains(&key) {
                if let Some(pd) = self.modal_stack.push_dialog_mut() {
                    pd.details_pending = None;
                    let len = pd.selected_file_changes(&self.diff_caches).len();
                    pd.selected_file = pd.selected_file.min(len.saturating_sub(1));
                }
            } else if let Some(pd) = self.modal_stack.push_dialog_mut()
                && pd.details_requested.as_ref() != Some(&key)
                && pd.details_pending.as_ref().map(|(k, _)| k) != Some(&key)
            {
                pd.details_pending = Some((key, now + DETAILS_DEBOUNCE));
            }
        }

        let desired_diff = self
            .modal_stack
            .push_dialog()
            .and_then(|pd| pd.desired_diff_key(&self.diff_caches));
        let cached = self.modal_stack.push_dialog_mut().and_then(|pd| {
            pd.diff
                .reconcile_fetch(desired_diff, &mut self.diff_caches, now, DETAILS_DEBOUNCE)
        });
        if let Some(diff) = cached {
            self.schedule_file_syntax(diff, effects);
        }
    }
}
