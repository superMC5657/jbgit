use std::time::Instant;

use jbgit_core::{GitOp, PaneId, RequestSlotId, WorkspaceTab};

use crate::dialogs::{ChoiceDialog, Dialog};
use crate::log_view::{DETAILS_DEBOUNCE, FileHistoryState};

use crate::app::{Action, AppState, DiffScope, Effect, ScrollPane};

impl AppState {
    pub(super) fn close_file_history(&mut self) {
        self.modal_stack.close_file_history();
        if self.modal_stack.file_history().is_none() {
            self.range_syntax.invalidate();
        }
    }

    pub(crate) fn jump_file_history_to_log(&mut self, effects: &mut Vec<Effect>) {
        let target_oid = self
            .modal_stack
            .file_history()
            .and_then(|fh| fh.selected_entry())
            .map(|e| e.oid);
        if let Some(oid) = target_oid {
            while self.modal_stack.file_history().is_some() || self.modal_stack.annotate().is_some()
            {
                self.close_annotate();
                self.close_file_history();
            }
            self.set_focus(WorkspaceTab::Log, PaneId::LogCommitTable);
            effects.extend(self.dispatch(Action::JumpToCommit(oid)));
        }
    }

    pub(super) fn dispatch_file_history_action(
        &mut self,
        action: &Action,
        effects: &mut Vec<Effect>,
    ) -> bool {
        match action {
            Action::OpenFileHistory {
                path,
                start_oid,
                follow_renames,
                line_range,
            } => {
                let norm = path.replace('\\', "/");
                if norm.is_empty() {
                    return true;
                }
                let normalized_range = line_range.map(|(a, b)| {
                    let lo = a.min(b).max(1);
                    let hi = a.max(b).max(lo);
                    (lo, hi)
                });
                let key = jbgit_core::FileHistoryKey::new(
                    norm,
                    *start_oid,
                    if normalized_range.is_some() {
                        false
                    } else {
                        *follow_renames
                    },
                    normalized_range,
                );
                let mut fh = FileHistoryState::with_diff_prefs(
                    key.clone(),
                    self.log.details.diff.context,
                    self.log.details.diff.whitespace,
                    self.log.details.diff.soft_wrap,
                );
                fh.diff.side_by_side = self.log.details.diff.side_by_side;
                self.blur_active_pane(false);
                self.modal_stack.dismiss_context_menus();
                self.modal_stack.open_file_history(fh);
                self.range_syntax.invalidate();
                effects.push(Effect::RequestFileHistory(key));
            }
            Action::OpenSelectionHistory {
                path,
                start_oid,
                start_line,
                end_line,
            } => {
                let norm = path.replace('\\', "/");
                if norm.is_empty() {
                    return true;
                }
                let lo = (*start_line).min(*end_line).max(1);
                let hi = (*start_line).max(*end_line).max(lo);
                let span = hi - lo + 1;
                let open_action = Action::OpenFileHistory {
                    path: norm.clone(),
                    start_oid: *start_oid,
                    follow_renames: false,
                    line_range: Some((lo, hi)),
                };
                if span > jbgit_core::MAX_SELECTION_HISTORY_LINES {
                    let lo_s = lo.to_string();
                    let hi_s = hi.to_string();
                    let span_s = span.to_string();
                    let body = self
                        .i18n
                        .t_fmt(
                            "dialog.selection_history_large.body",
                            &[
                                ("path", &norm),
                                ("start", &lo_s),
                                ("end", &hi_s),
                                ("lines", &span_s),
                            ],
                        )
                        .split('\n')
                        .map(str::to_string)
                        .collect();
                    let dlg = ChoiceDialog::confirm_with_default(
                        self.i18n.t("dialog.selection_history_large.title"),
                        body,
                        self.i18n.t("dialog.selection_history_large.confirm_btn"),
                        self.i18n.cancel(),
                        false,
                        true,
                        vec![open_action],
                    );
                    effects
                        .extend(self.dispatch(Action::OpenDialog(Box::new(Dialog::Choice(dlg)))));
                } else {
                    effects.extend(self.dispatch(open_action));
                }
            }
            Action::FileHistoryMove { delta, extend } => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.move_selection(*delta, *extend);
                }
            }
            Action::FileHistorySelect { idx, extend } => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.select_row(*idx, *extend);
                }
            }
            Action::FileHistoryToggleFollow => {
                let all_branches = self.modal_stack.file_history().is_some_and(|fh| {
                    matches!(fh.key.scope, jbgit_core::HistoryBranchScope::AllBranches)
                });
                if all_branches {
                    self.status_notice = Some(
                        self.i18n
                            .t("toast.file_history_follow_disabled_all")
                            .to_string(),
                    );
                } else if let Some(fh) = self.modal_stack.file_history_mut()
                    && let Some(key) = fh.toggle_follow()
                {
                    effects.push(Effect::RequestFileHistory(key));
                }
            }
            Action::FileHistoryCycleBranchScope => {
                if self
                    .modal_stack
                    .file_history()
                    .is_some_and(|fh| !fh.is_selection_history())
                {
                    let anchor = self
                        .hit_registry
                        .find(|t| {
                            matches!(
                                t,
                                crate::hit_test::HitTarget::FileHistoryToolbar(
                                    crate::hit_test::FileHistoryToolbarButton::BranchScope
                                )
                            )
                        })
                        .map(|r| (r.rect.x, r.rect.y.saturating_add(1)))
                        .unwrap_or_else(|| (self.terminal_area.x + 6, self.terminal_area.y + 4));
                    effects.extend(self.dispatch(Action::OpenContextMenuForTarget {
                        target: crate::hit_test::HitTarget::FileHistoryToolbar(
                            crate::hit_test::FileHistoryToolbarButton::BranchScope,
                        ),
                        anchor,
                    }));
                }
            }
            Action::FileHistorySetBranchScope(scope) => {
                if let Some(fh) = self.modal_stack.file_history_mut()
                    && let Some(key) = fh.set_branch_scope(scope.clone())
                {
                    effects.push(Effect::RequestFileHistory(key));
                }
            }
            Action::FileHistoryLoadMore => {
                if let Some(fh) = self.modal_stack.file_history_mut()
                    && let Some(key) = fh.load_more()
                {
                    effects.push(Effect::RequestFileHistory(key));
                }
            }
            Action::FileHistorySearchOpen => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.open_search();
                }
            }
            Action::FileHistorySearchChar(ch) => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.search_push_char(*ch);
                }
            }
            Action::FileHistorySearchBackspace => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.search_backspace();
                }
            }
            Action::FileHistorySearchClear => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.search_clear();
                }
            }
            Action::FileHistorySearchConfirm => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.search_confirm();
                }
            }
            Action::FileHistorySearchClose => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.search_close();
                }
            }
            Action::FileHistoryToggleMarkAnchor => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.toggle_mark_anchor();
                }
            }
            Action::FileHistoryToggleCommitDetails => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.toggle_commit_details();
                }
            }
            Action::FileHistoryToggleAffectedFiles => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.toggle_affected_files();
                }
            }
            Action::FileHistoryAffectedMove(delta) => {
                let len = self
                    .modal_stack
                    .file_history()
                    .and_then(|fh| fh.desired_details_key())
                    .and_then(|k| self.diff_caches.peek_details(&k))
                    .map_or(0, |b| b.changes.len());
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.move_affected(*delta, len);
                }
            }
            Action::FileHistoryAffectedSelect(idx) => {
                let len = self
                    .modal_stack
                    .file_history()
                    .and_then(|fh| fh.desired_details_key())
                    .and_then(|k| self.diff_caches.peek_details(&k))
                    .map_or(0, |b| b.changes.len());
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.select_affected(*idx, len);
                }
            }
            Action::FileHistoryOpenRepoVersion => {
                let target = self.modal_stack.file_history().and_then(|fh| {
                    let e = fh.selected_entry()?;
                    if e.kind == jbgit_core::FileStatusKind::Deleted {
                        return None;
                    }
                    Some(jbgit_core::TreeBlobKey {
                        oid: e.oid,
                        path: e.path_at_commit.clone(),
                    })
                });
                if let Some(key) = target {
                    if let Some(fh) = self.modal_stack.file_history_mut() {
                        fh.show_repo_version = true;
                        fh.repo_version_blob = None;
                        fh.repo_version_syntax = None;
                        fh.repo_version_requested = Some(key.clone());
                        fh.repo_version_scroll.reset();
                    }
                    self.tree_syntax.invalidate();
                    effects.push(Effect::RequestTreeBlob {
                        slot: RequestSlotId::FileHistoryRepoVersion,
                        key,
                    });
                } else if self.modal_stack.file_history().is_some() {
                    self.status_notice =
                        Some(self.i18n.t("menu.log_change.deleted_in_commit").to_string());
                }
            }
            Action::FileHistoryCloseRepoVersion => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.close_repo_version();
                }
            }
            Action::FileHistoryBlobScroll(delta) => {
                self.scroll_pane(ScrollPane::FileHistoryBlob, *delta);
            }
            Action::FileHistoryGetVersion => {
                if let Err(msg) = self.require_no_ongoing() {
                    self.status_notice = Some(msg);
                    return true;
                }
                let target = self.modal_stack.file_history().and_then(|fh| {
                    let e = fh.selected_entry()?;
                    if e.kind == jbgit_core::FileStatusKind::Deleted {
                        return None;
                    }
                    Some((e.oid, e.path_at_commit.clone()))
                });
                if let Some((oid, path)) = target {
                    let short = oid.short();
                    let body_lines: Vec<String> = self
                        .i18n
                        .t_fmt(
                            "dialog.restore_file.body",
                            &[("path", &path), ("short", &short)],
                        )
                        .split('\n')
                        .map(str::to_string)
                        .collect();
                    let dlg = ChoiceDialog::confirm(
                        self.i18n.t("dialog.restore_file.title"),
                        body_lines,
                        self.i18n.t("dialog.restore_file.confirm_btn"),
                        self.i18n.cancel(),
                        vec![Action::RunGitOp(GitOp::CheckoutPaths {
                            rev: oid.to_string(),
                            paths: vec![path],
                        })],
                    );
                    effects
                        .extend(self.dispatch(Action::OpenDialog(Box::new(Dialog::Choice(dlg)))));
                } else if self.modal_stack.file_history().is_some() {
                    self.status_notice =
                        Some(self.i18n.t("menu.log_change.deleted_in_commit").to_string());
                }
            }
            Action::FileHistoryCopyPatch => {
                if let Some((oid, path)) = self
                    .modal_stack
                    .file_history()
                    .and_then(|fh| fh.selected_entry())
                    .map(|e| (e.oid, e.path_at_commit.clone()))
                {
                    effects.extend(self.dispatch(Action::RunGitOp(GitOp::PatchToClipboard {
                        source: jbgit_core::PatchSource::CommitFile { oid, path },
                        reverse: false,
                    })));
                }
            }
            Action::FileHistoryCopyHash => {
                if let Some(oid) = self
                    .modal_stack
                    .file_history()
                    .and_then(|fh| fh.selected_entry())
                    .map(|e| e.oid)
                {
                    effects.extend(self.dispatch(Action::CopyText(oid.to_string())));
                }
            }
            Action::FileHistoryToggleCompareLocal => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.toggle_compare_local();
                }
            }
            Action::FileHistoryToggleZoom => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.toggle_zoom();
                }
            }
            Action::FileHistorySetFocus(focus) => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.set_focus(*focus);
                }
            }
            Action::FileHistoryToggleFocus => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.toggle_focus();
                }
            }
            Action::DiffJumpHunk(DiffScope::FileHistory, delta) => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.jump_diff_hunk(*delta, &self.diff_caches);
                }
            }
            Action::DiffToggleSideBySide(DiffScope::FileHistory) => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.toggle_side_by_side();
                }
            }
            Action::DiffCycleContext(DiffScope::FileHistory) => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.cycle_context();
                }
            }
            Action::DiffCycleWhitespace(DiffScope::FileHistory) => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.cycle_whitespace();
                }
            }
            Action::DiffToggleSoftWrap(DiffScope::FileHistory) => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.toggle_soft_wrap();
                }
            }
            Action::DiffScrollHoriz(DiffScope::FileHistory, delta) => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.diff.scroll_horiz(*delta);
                }
            }
            Action::DiffSearchOpen(DiffScope::FileHistory) => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.diff.search.open();
                }
            }
            Action::DiffSearchChar(DiffScope::FileHistory, ch) => {
                let tab_size = self.config.jbgit.diff.tab_size;
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.diff.search.push_char(*ch);
                    let diff = fh.current_diff_arc(&self.diff_caches);
                    fh.diff.refresh_search(diff.as_ref(), tab_size);
                }
            }
            Action::DiffSearchBackspace(DiffScope::FileHistory) => {
                let tab_size = self.config.jbgit.diff.tab_size;
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.diff.search.backspace();
                    let diff = fh.current_diff_arc(&self.diff_caches);
                    fh.diff.refresh_search(diff.as_ref(), tab_size);
                }
            }
            Action::DiffSearchClear(DiffScope::FileHistory) => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.diff.search.clear_query();
                }
            }
            Action::DiffSearchConfirm(DiffScope::FileHistory) => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.diff.search.finish_editing();
                }
            }
            Action::DiffSearchClose(DiffScope::FileHistory) => {
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    fh.diff.search.close();
                }
            }
            Action::DiffSearchJump {
                scope: DiffScope::FileHistory,
                delta,
                wrap,
            } => {
                let tab_size = self.config.jbgit.diff.tab_size;
                if let Some(fh) = self.modal_stack.file_history_mut() {
                    let diff = fh.current_diff_arc(&self.diff_caches);
                    fh.diff.jump_search(*delta, *wrap, diff.as_ref(), tab_size);
                }
            }
            Action::DiffScroll(DiffScope::FileHistory, delta) => {
                self.scroll_pane(ScrollPane::FileHistoryDiff, *delta);
            }
            Action::FileHistoryJumpToLog => self.jump_file_history_to_log(effects),
            Action::FileHistoryAnnotate => {
                if let Some(fh) = self.modal_stack.file_history() {
                    let (path, rev) = match fh.selected_entry() {
                        Some(entry) => (entry.path_at_commit.clone(), Some(entry.oid)),
                        None => (fh.key.path.clone(), fh.key.start_oid),
                    };
                    effects.extend(self.dispatch(Action::OpenAnnotate { path, rev }));
                }
            }
            Action::FileHistoryEscape => {
                let (repo_ver, diff_search, list_search, affected, details, pinned, zoomed) =
                    match self.modal_stack.file_history() {
                        Some(fh) => (
                            fh.show_repo_version,
                            fh.diff.search.active,
                            fh.search_active,
                            fh.show_affected_files,
                            fh.show_commit_details,
                            fh.anchor_pinned,
                            fh.diff.zoomed,
                        ),
                        None => (false, false, false, false, false, false, false),
                    };
                if repo_ver {
                    if let Some(fh) = self.modal_stack.file_history_mut() {
                        fh.close_repo_version();
                    }
                } else if diff_search {
                    if let Some(fh) = self.modal_stack.file_history_mut() {
                        fh.diff.search.close();
                    }
                } else if list_search {
                    if let Some(fh) = self.modal_stack.file_history_mut() {
                        fh.search_close();
                    }
                } else if affected {
                    if let Some(fh) = self.modal_stack.file_history_mut() {
                        fh.toggle_affected_files();
                    }
                } else if details {
                    if let Some(fh) = self.modal_stack.file_history_mut() {
                        fh.toggle_commit_details();
                    }
                } else if pinned {
                    if let Some(fh) = self.modal_stack.file_history_mut() {
                        fh.clear_anchor();
                    }
                } else if zoomed {
                    if let Some(fh) = self.modal_stack.file_history_mut() {
                        fh.toggle_zoom();
                    }
                } else {
                    self.close_file_history();
                }
            }
            _ => return false,
        }
        true
    }

    /// Schedules debounced diff fetches (0 ms on LRU cache hit) and optional
    /// commit-details fetches for `ModalLayer::FileHistory`.
    pub fn reconcile_file_history_requests(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        if let Some(det_key) = self
            .modal_stack
            .file_history()
            .and_then(|fh| fh.desired_details_key())
            && self.diff_caches.peek_details(&det_key).is_none()
            && let Some(fh) = self.modal_stack.file_history_mut()
            && fh.details_requested.as_ref() != Some(&det_key)
        {
            fh.details_requested = Some(det_key.clone());
            effects.push(Effect::RequestCommitDetails {
                slot: RequestSlotId::FileHistoryCommitDetails,
                key: det_key,
            });
        }

        if self
            .modal_stack
            .file_history()
            .is_some_and(crate::log_view::FileHistoryState::uses_range_patch)
        {
            let range_job = if let Some(fh) = self.modal_stack.file_history_mut() {
                fh.diff.pending = None;
                let range = fh.key.line_range;
                let oid = fh.selected_entry().map(|e| e.oid);
                let built = fh.ensure_range_diff();
                match (oid, range, built) {
                    (Some(oid), Some(range), Some(diff)) if fh.current_range_syntax().is_none() => {
                        Some((oid, range, diff))
                    }
                    _ => None,
                }
            } else {
                None
            };
            if let Some((oid, range, diff)) = range_job {
                self.schedule_range_syntax(oid, range, diff, effects);
            }
            return;
        }
        let desired_key = self
            .modal_stack
            .file_history()
            .and_then(|fh| fh.desired_diff_key_with_store(&self.diff_caches));
        let cached = self.modal_stack.file_history_mut().and_then(|fh| {
            fh.diff
                .reconcile_fetch(desired_key, &mut self.diff_caches, now, DETAILS_DEBOUNCE)
        });
        if let Some(diff) = cached {
            self.schedule_file_syntax(diff, effects);
        }
    }
}
