use std::sync::Arc;
use std::time::Instant;

use jbgit_core::{PaneId, RequestSlotId, WorkspaceTab};

use crate::log_view::{AnnotateFocus, AnnotateNavFrame, AnnotateState, DETAILS_DEBOUNCE};

use crate::app::{Action, AppState, DiffScope, Effect, ScrollPane};

impl AppState {
    pub(super) fn close_annotate(&mut self) {
        self.modal_stack.close_annotate();
        if self.modal_stack.annotate().is_none() {
            self.blame_syntax.invalidate();
        }
    }

    pub(crate) fn jump_annotate_to_log(&mut self, effects: &mut Vec<Effect>) {
        let target_oid = self
            .modal_stack
            .annotate()
            .and_then(|ann| ann.selected_line())
            .map(|l| l.oid);
        match target_oid {
            Some(oid) if !oid.is_zero() => {
                while self.modal_stack.file_history().is_some()
                    || self.modal_stack.annotate().is_some()
                {
                    self.close_annotate();
                    self.close_file_history();
                }
                self.set_focus(WorkspaceTab::Log, PaneId::LogCommitTable);
                effects.extend(self.dispatch(Action::JumpToCommit(oid)));
            }
            Some(_) => {
                self.status_notice = Some(self.i18n.t("toast.annotate_uncommitted").to_string());
            }
            None => {}
        }
    }

    fn load_or_request_blame(&mut self, key: jbgit_core::BlameKey, effects: &mut Vec<Effect>) {
        self.blame_syntax.invalidate();
        if let Some(cached) = self.diff_caches.get_blame(&key) {
            if let Some(ann) = self.modal_stack.annotate_mut() {
                ann.apply_loaded_bundle(Arc::clone(&cached));
            }
            self.schedule_blame_syntax(cached, effects);
        } else {
            effects.push(Effect::RequestBlame(key));
        }
    }

    pub(super) fn dispatch_annotate_action(
        &mut self,
        action: &Action,
        effects: &mut Vec<Effect>,
    ) -> bool {
        match action {
            Action::OpenAnnotate { path, rev } => {
                let norm = path.replace('\\', "/");
                if norm.is_empty() {
                    return true;
                }
                let key = jbgit_core::BlameKey {
                    path: norm,
                    rev: *rev,
                    options: jbgit_core::BlameOptions {
                        ignore_whitespace: self.config.jbgit.annotate.ignore_whitespace,
                        move_detection: self.config.jbgit.annotate.detect_moves.to_core(),
                        prefer_commit_date: self.config.jbgit.annotate.prefer_commit_date,
                    },
                };
                let ann = AnnotateState::from_log_diff(
                    key.clone(),
                    &self.log.details.diff,
                    &self.config.jbgit.annotate,
                );
                self.blur_active_pane(false);
                self.modal_stack.dismiss_context_menus();
                self.modal_stack.open_annotate(ann);
                self.load_or_request_blame(key, effects);
            }
            Action::AnnotateMove(delta) => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.move_cursor(*delta, false);
                }
            }
            Action::AnnotateMoveExtend(delta) => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.move_cursor(*delta, true);
                }
            }
            Action::AnnotateSelectLine { line_idx, extend } => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.select_line(*line_idx, *extend);
                }
            }
            Action::AnnotateScroll(delta) => {
                self.scroll_pane(ScrollPane::Annotate, *delta);
            }
            Action::AnnotateToggleVisual => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.toggle_visual();
                }
            }
            Action::AnnotateToggleWhitespace => {
                let key = self.modal_stack.annotate_mut().map(|ann| {
                    ann.key.options.ignore_whitespace = !ann.key.options.ignore_whitespace;
                    ann.pending_focus_line = ann.selected_line().map(|l| l.final_line);
                    ann.loading = true;
                    ann.error = None;
                    ann.syntax = None;
                    ann.diff.requested = None;
                    ann.diff.pending = None;
                    ann.key.clone()
                });
                if let Some(key) = key {
                    self.load_or_request_blame(key, effects);
                }
            }
            Action::AnnotateToggleMoves => {
                let key = self.modal_stack.annotate_mut().map(|ann| {
                    ann.key.options.move_detection = ann.key.options.move_detection.next();
                    ann.pending_focus_line = ann.selected_line().map(|l| l.final_line);
                    ann.loading = true;
                    ann.error = None;
                    ann.syntax = None;
                    ann.diff.requested = None;
                    ann.diff.pending = None;
                    ann.key.clone()
                });
                if let Some(key) = key {
                    self.load_or_request_blame(key, effects);
                }
            }
            Action::AnnotateToggleDateMode => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.key.options.prefer_commit_date = !ann.key.options.prefer_commit_date;
                }
            }
            Action::AnnotateCycleColorMode => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.color_mode = ann.color_mode.next();
                }
            }
            Action::AnnotateToggleHashColumn => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.show_hash = !ann.show_hash;
                }
            }
            Action::AnnotateToggleAuthorColumn => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.show_author = !ann.show_author;
                }
            }
            Action::AnnotateToggleDateColumn => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.show_date = !ann.show_date;
                }
            }
            Action::AnnotateToggleCommitDetails => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.show_commit_details = !ann.show_commit_details;
                    if !ann.show_commit_details {
                        ann.details_requested = None;
                    }
                }
            }
            Action::AnnotateToggleDiff => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.show_diff = !ann.show_diff;
                    if !ann.show_diff {
                        ann.focus = AnnotateFocus::Code;
                        ann.diff.pending = None;
                    }
                    ann.diff.scroll.reset();
                }
            }
            Action::AnnotateToggleFocus => {
                if let Some(ann) = self.modal_stack.annotate_mut()
                    && ann.show_diff
                    && !ann.show_commit_details
                {
                    ann.focus = match ann.focus {
                        AnnotateFocus::Code => AnnotateFocus::Diff,
                        AnnotateFocus::Diff => AnnotateFocus::Code,
                    };
                }
            }
            Action::AnnotateSetFocus(focus) => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.focus = if ann.show_diff && !ann.show_commit_details {
                        *focus
                    } else {
                        AnnotateFocus::Code
                    };
                }
            }
            Action::DiffJumpHunk(DiffScope::Annotate, delta) => {
                let head_oid = self.repo_snapshot.as_ref().and_then(|s| s.head_oid);
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    let diff = ann
                        .desired_diff_key(head_oid)
                        .and_then(|k| self.diff_caches.peek_diff(&k));
                    ann.diff.jump_hunk(*delta, diff);
                }
            }
            Action::DiffToggleSideBySide(DiffScope::Annotate) => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.diff.toggle_side_by_side();
                }
            }
            Action::DiffCycleContext(DiffScope::Annotate) => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.diff.cycle_context();
                }
            }
            Action::DiffCycleWhitespace(DiffScope::Annotate) => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.diff.cycle_whitespace();
                }
            }
            Action::DiffToggleSoftWrap(DiffScope::Annotate) => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.diff.toggle_soft_wrap();
                }
            }
            Action::DiffScrollHoriz(DiffScope::Annotate, delta) => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.diff.scroll_horiz(*delta);
                }
            }
            Action::DiffSearchOpen(DiffScope::Annotate) => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.diff.search.open();
                }
            }
            Action::DiffSearchChar(DiffScope::Annotate, ch) => {
                let head_oid = self.repo_snapshot.as_ref().and_then(|s| s.head_oid);
                let tab_size = self.config.jbgit.diff.tab_size;
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.diff.search.push_char(*ch);
                    let diff = ann
                        .desired_diff_key(head_oid)
                        .and_then(|k| self.diff_caches.peek_diff(&k).cloned());
                    ann.diff.refresh_search(diff.as_ref(), tab_size);
                }
            }
            Action::DiffSearchBackspace(DiffScope::Annotate) => {
                let head_oid = self.repo_snapshot.as_ref().and_then(|s| s.head_oid);
                let tab_size = self.config.jbgit.diff.tab_size;
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.diff.search.backspace();
                    let diff = ann
                        .desired_diff_key(head_oid)
                        .and_then(|k| self.diff_caches.peek_diff(&k).cloned());
                    ann.diff.refresh_search(diff.as_ref(), tab_size);
                }
            }
            Action::DiffSearchClear(DiffScope::Annotate) => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.diff.search.clear_query();
                }
            }
            Action::DiffSearchConfirm(DiffScope::Annotate) => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.diff.search.finish_editing();
                }
            }
            Action::DiffSearchClose(DiffScope::Annotate) => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.diff.search.close();
                }
            }
            Action::DiffSearchJump {
                scope: DiffScope::Annotate,
                delta,
                wrap,
            } => {
                let head_oid = self.repo_snapshot.as_ref().and_then(|s| s.head_oid);
                let tab_size = self.config.jbgit.diff.tab_size;
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    let diff = ann
                        .desired_diff_key(head_oid)
                        .and_then(|k| self.diff_caches.peek_diff(&k).cloned());
                    ann.diff.jump_search(*delta, *wrap, diff.as_ref(), tab_size);
                }
            }
            Action::DiffScroll(DiffScope::Annotate, delta) => {
                self.scroll_pane(ScrollPane::AnnotateDiff, *delta);
            }
            Action::AnnotatePreviousRev => {
                let head_oid = self.repo_snapshot.as_ref().and_then(|s| s.head_oid);
                let target = if let Some(ann) = self.modal_stack.annotate() {
                    ann.selected_line().and_then(|line| {
                        if line.oid.is_zero() {
                            head_oid.filter(|_| ann.key.rev.is_none()).map(|h| {
                                let p = if line.orig_path.is_empty() {
                                    ann.key.path.clone()
                                } else {
                                    line.orig_path.clone()
                                };
                                (h, p, line.final_line)
                            })
                        } else {
                            ann.selected_previous().map(|(oid, prev_path)| {
                                let p = if prev_path.is_empty() {
                                    ann.key.path.clone()
                                } else {
                                    prev_path.clone()
                                };
                                (*oid, p, line.orig_line.max(1))
                            })
                        }
                    })
                } else {
                    None
                };
                if let Some((prev_oid, prev_path, focus_line)) = target {
                    let new_key = self.modal_stack.annotate_mut().map(|ann| {
                        let nav_frame = AnnotateNavFrame {
                            key: ann.key.clone(),
                            cursor: ann.cursor,
                        };
                        ann.nav_back.push(nav_frame);
                        ann.key = jbgit_core::BlameKey {
                            path: prev_path,
                            rev: Some(prev_oid),
                            options: ann.key.options,
                        };
                        ann.loading = true;
                        ann.error = None;
                        ann.syntax = None;
                        ann.visual_anchor = None;
                        ann.pending_focus_line = Some(focus_line);
                        ann.diff.requested = None;
                        ann.diff.pending = None;
                        ann.diff.scroll.reset();
                        ann.details_requested = None;
                        ann.key.clone()
                    });
                    if let Some(new_key) = new_key {
                        self.load_or_request_blame(new_key, effects);
                    }
                } else if self.modal_stack.annotate().is_some() {
                    self.status_notice =
                        Some(self.i18n.t("toast.annotate_no_previous").to_string());
                }
            }
            Action::AnnotateThisRev => {
                let target = self.modal_stack.annotate().and_then(|ann| {
                    let line = ann.selected_line()?;
                    if line.oid.is_zero() {
                        return None;
                    }
                    let path = if line.orig_path.is_empty() {
                        ann.key.path.clone()
                    } else {
                        line.orig_path.clone()
                    };
                    Some((line.oid, path, line.orig_line.max(1)))
                });
                if let Some((rev_oid, rev_path, focus_line)) = target {
                    let new_key = self.modal_stack.annotate_mut().map(|ann| {
                        let nav_frame = AnnotateNavFrame {
                            key: ann.key.clone(),
                            cursor: ann.cursor,
                        };
                        ann.nav_back.push(nav_frame);
                        ann.key = jbgit_core::BlameKey {
                            path: rev_path,
                            rev: Some(rev_oid),
                            options: ann.key.options,
                        };
                        ann.loading = true;
                        ann.error = None;
                        ann.syntax = None;
                        ann.visual_anchor = None;
                        ann.pending_focus_line = Some(focus_line);
                        ann.diff.requested = None;
                        ann.diff.pending = None;
                        ann.diff.scroll.reset();
                        ann.details_requested = None;
                        ann.key.clone()
                    });
                    if let Some(new_key) = new_key {
                        self.load_or_request_blame(new_key, effects);
                    }
                } else if self.modal_stack.annotate().is_some() {
                    self.status_notice =
                        Some(self.i18n.t("toast.annotate_uncommitted").to_string());
                }
            }
            Action::AnnotateNavBack => {
                let key = self.modal_stack.annotate_mut().and_then(|ann| {
                    let frame = ann.nav_back.pop()?;
                    let current_prefer_commit_date = ann.key.options.prefer_commit_date;
                    ann.key = frame.key;
                    ann.key.options.prefer_commit_date = current_prefer_commit_date;
                    ann.cursor = frame.cursor;
                    ann.loading = true;
                    ann.error = None;
                    ann.syntax = None;
                    ann.visual_anchor = None;
                    ann.pending_focus_line = Some(frame.cursor as u32 + 1);
                    ann.diff.requested = None;
                    ann.diff.pending = None;
                    ann.diff.scroll.reset();
                    ann.details_requested = None;
                    Some(ann.key.clone())
                });
                if let Some(key) = key {
                    self.load_or_request_blame(key, effects);
                }
            }
            Action::AnnotateJumpToLog => self.jump_annotate_to_log(effects),
            Action::AnnotateShowSelectionHistory => {
                let target = self.modal_stack.annotate().and_then(|ann| {
                    let (start_line, end_line) = ann.selected_line_range()?;
                    Some((ann.key.path.clone(), ann.key.rev, start_line, end_line))
                });
                if let Some((path, start_oid, start_line, end_line)) = target {
                    effects.extend(self.dispatch(Action::OpenSelectionHistory {
                        path,
                        start_oid,
                        start_line,
                        end_line,
                    }));
                }
            }
            Action::AnnotateCopyHash => {
                if let Some(oid) = self
                    .modal_stack
                    .annotate()
                    .and_then(|ann| ann.selected_line())
                    .map(|l| l.oid)
                {
                    if oid.is_zero() {
                        self.status_notice =
                            Some(self.i18n.t("toast.annotate_uncommitted").to_string());
                    } else {
                        effects.extend(self.dispatch(Action::CopyText(oid.to_string())));
                    }
                }
            }
            Action::AnnotateGotoLineStart => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.goto_line_input = Some(String::new());
                }
            }
            Action::AnnotateGotoLineChar(ch) => {
                if ch.is_ascii_digit()
                    && let Some(ann) = self.modal_stack.annotate_mut()
                    && let Some(buf) = ann.goto_line_input.as_mut()
                    && buf.len() < 10
                {
                    buf.push(*ch);
                }
            }
            Action::AnnotateGotoLineBackspace => {
                if let Some(ann) = self.modal_stack.annotate_mut()
                    && let Some(buf) = ann.goto_line_input.as_mut()
                {
                    buf.pop();
                }
            }
            Action::AnnotateGotoLineConfirm => {
                if let Some(ann) = self.modal_stack.annotate_mut()
                    && let Some(buf) = ann.goto_line_input.take()
                    && let Ok(ln) = buf.trim().parse::<u32>()
                    && ln > 0
                {
                    let idx = ann
                        .bundle
                        .as_ref()
                        .and_then(|b| b.lines.iter().position(|l| l.final_line >= ln))
                        .unwrap_or_else(|| ln.saturating_sub(1) as usize);
                    ann.select_line(idx, false);
                }
            }
            Action::AnnotateGotoLineCancel => {
                if let Some(ann) = self.modal_stack.annotate_mut() {
                    ann.goto_line_input = None;
                }
            }
            Action::AnnotateEscape => {
                let (has_search, has_goto, has_details, has_visual) =
                    match self.modal_stack.annotate() {
                        Some(ann) => (
                            ann.diff.search.active,
                            ann.goto_line_input.is_some(),
                            ann.show_commit_details,
                            ann.visual_anchor.is_some(),
                        ),
                        None => (false, false, false, false),
                    };
                if has_search {
                    if let Some(ann) = self.modal_stack.annotate_mut() {
                        ann.diff.search.close();
                    }
                } else if has_goto {
                    if let Some(ann) = self.modal_stack.annotate_mut() {
                        ann.goto_line_input = None;
                    }
                } else if has_details {
                    if let Some(ann) = self.modal_stack.annotate_mut() {
                        ann.show_commit_details = false;
                        ann.details_requested = None;
                    }
                } else if has_visual {
                    if let Some(ann) = self.modal_stack.annotate_mut() {
                        ann.clear_visual();
                    }
                } else {
                    self.close_annotate();
                }
            }
            _ => return false,
        }
        true
    }

    /// Schedules debounced diff fetches (0 ms on LRU cache hit) and optional
    /// commit-details fetches for `ModalLayer::Annotate`.
    pub fn reconcile_annotate_requests(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        let head_oid = self.repo_snapshot.as_ref().and_then(|s| s.head_oid);
        let desired_key = self
            .modal_stack
            .annotate()
            .and_then(|ann| ann.desired_diff_key(head_oid));
        let cached = self.modal_stack.annotate_mut().and_then(|ann| {
            ann.diff
                .reconcile_fetch(desired_key, &mut self.diff_caches, now, DETAILS_DEBOUNCE)
        });
        if let Some(diff) = cached {
            self.schedule_file_syntax(diff, effects);
        }

        if let Some(det_key) = self
            .modal_stack
            .annotate()
            .and_then(|ann| ann.desired_details_key())
            && self.diff_caches.peek_details(&det_key).is_none()
            && let Some(ann) = self.modal_stack.annotate_mut()
            && ann.details_requested.as_ref() != Some(&det_key)
        {
            ann.details_requested = Some(det_key.clone());
            effects.push(Effect::RequestCommitDetails {
                slot: RequestSlotId::AnnotateCommitDetails,
                key: det_key,
            });
        }
    }
}
