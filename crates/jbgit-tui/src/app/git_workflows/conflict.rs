use std::collections::BTreeSet;

use crossterm::event::{KeyCode, KeyModifiers};
use jbgit_core::{
    ConflictChoice, GitOp, OngoingStep, PaneId, RepositoryState, SpecialConflictInfo,
    SpecialConflictKind, WorkspaceTab, conflict_side_statuses, is_reverse_conflict_state,
};

use crate::app::{
    Action, AppState, ConflictInlineEditor, ConflictMergeState, ConflictQueueEntry,
    ConflictQueueState, Effect,
};
use crate::dialogs::{ChoiceDialog, ChoiceOption, Dialog};

fn format_byte_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

impl AppState {
    pub(super) fn dispatch_conflict_action(
        &mut self,
        action: &Action,
        effects: &mut Vec<Effect>,
    ) -> bool {
        match action {
            Action::OpenConflictResolver(path) => {
                self.blur_active_pane(false);
                self.modal_stack.open_conflict_resolver(ConflictMergeState {
                    path: path.clone(),
                    doc: None,
                    selected_block: 0,
                    scroll: crate::app::ScrollViewport::new(),
                    h_scroll: 0,
                    show_base: false,
                    inline_editor: None,
                    externally_resolved: false,
                });
                effects.push(Effect::LoadConflictDocument(path.clone()));
            }
            Action::OpenConflictQueue => {
                self.open_conflict_queue_modal();
            }
            Action::CloseConflictQueue => {
                self.modal_stack.close_conflict_queue();
            }
            Action::OpenExternalMergetool(path) => {
                effects.push(Effect::OpenExternalMergetool(path.clone()));
            }
            Action::ConflictSelectBlock(delta) => {
                if let Some(cm) = self.modal_stack.conflict_merge_mut()
                    && let Some(doc) = &cm.doc
                    && doc.conflict_count > 0
                {
                    let next = (cm.selected_block as isize + delta)
                        .clamp(0, doc.conflict_count as isize - 1)
                        as usize;
                    cm.selected_block = next;
                    cm.ensure_selected_block_visible();
                }
            }
            Action::ConflictSetBlock(idx) => {
                if let Some(cm) = self.modal_stack.conflict_merge_mut()
                    && let Some(doc) = &cm.doc
                    && *idx < doc.conflict_count
                {
                    cm.selected_block = *idx;
                    cm.ensure_selected_block_visible();
                }
            }
            Action::ConflictApplyChoice(choice) => {
                if let Some(cm) = self.modal_stack.conflict_merge_mut()
                    && let Some(doc) = &mut cm.doc
                {
                    if doc.is_delete_modify()
                        && matches!(
                            choice,
                            ConflictChoice::BothOursFirst
                                | ConflictChoice::BothTheirsFirst
                                | ConflictChoice::Neither
                                | ConflictChoice::Custom(_)
                        )
                    {
                        return true;
                    }
                    doc.set_choice(cm.selected_block, choice.clone());
                    if choice.is_resolved() && cm.selected_block + 1 < doc.conflict_count {
                        cm.selected_block += 1;
                        cm.ensure_selected_block_visible();
                    }
                }
            }
            Action::ConflictAcceptAll(choice) => {
                if let Some(cm) = self.modal_stack.conflict_merge_mut()
                    && let Some(doc) = &mut cm.doc
                {
                    doc.accept_all(choice.clone());
                }
            }
            Action::ConflictApplyNonConflicting => {
                let applied = if let Some(cm) = self.modal_stack.conflict_merge_mut()
                    && let Some(doc) = &mut cm.doc
                {
                    let count = doc.apply_non_conflicting();
                    if let Some(next_unres) = doc.first_unresolved_block() {
                        cm.selected_block = next_unres;
                        cm.ensure_selected_block_visible();
                    }
                    Some(count)
                } else {
                    None
                };
                if let Some(count) = applied {
                    let count_s = count.to_string();
                    self.status_notice = Some(if count > 0 {
                        self.i18n
                            .t_fmt("toast.conflict_applied_auto", &[("count", &count_s)])
                    } else {
                        self.i18n.t("toast.conflict_no_auto").to_string()
                    });
                }
            }
            Action::ConflictToggleBase => {
                if let Some(cm) = self.modal_stack.conflict_merge_mut() {
                    cm.show_base = !cm.show_base;
                }
            }
            Action::ConflictHorizontalScroll(delta) => {
                if let Some(cm) = self.modal_stack.conflict_merge_mut() {
                    if *delta >= 0 {
                        cm.h_scroll = cm.h_scroll.saturating_add(*delta as usize);
                    } else {
                        cm.h_scroll = cm.h_scroll.saturating_sub(delta.unsigned_abs());
                    }
                }
            }
            Action::ConflictStartInlineEdit => {
                if let Some(cm) = self.modal_stack.conflict_merge_mut()
                    && let Some(doc) = &cm.doc
                    && !doc.is_delete_modify()
                    && let Some(blk) = doc.block(cm.selected_block)
                {
                    let initial = blk
                        .resolved_lines()
                        .unwrap_or_else(|| blk.ours_lines.clone());
                    cm.inline_editor = Some(ConflictInlineEditor::open(cm.selected_block, initial));
                }
            }
            Action::ConflictInlineEditKey(key) => {
                let mut notice = None;
                let matched = self
                    .config
                    .keymap
                    .match_key_in_scopes(&[crate::config::KeymapScope::TextInput], key, |a| {
                        matches!(
                            a,
                            crate::keymap::KeyAction::TextSubmit
                                | crate::keymap::KeyAction::TextNewline
                                | crate::keymap::KeyAction::TextCancel
                                | crate::keymap::KeyAction::TextConfirm
                                | crate::keymap::KeyAction::TextBackspace
                                | crate::keymap::KeyAction::TextDelete
                                | crate::keymap::KeyAction::TextMoveLeft
                                | crate::keymap::KeyAction::TextMoveRight
                                | crate::keymap::KeyAction::TextMoveUp
                                | crate::keymap::KeyAction::TextMoveDown
                                | crate::keymap::KeyAction::TextMoveHome
                                | crate::keymap::KeyAction::TextMoveEnd
                                | crate::keymap::KeyAction::TextComplete
                        )
                    })
                    .cloned();
                if let Some(cm) = self.modal_stack.conflict_merge_mut()
                    && let Some(ed) = cm.inline_editor.as_mut()
                {
                    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                    let alt = key.modifiers.contains(KeyModifiers::ALT);
                    match matched {
                        Some(
                            crate::keymap::KeyAction::TextSubmit
                            | crate::keymap::KeyAction::TextNewline,
                        ) => {
                            if commit_conflict_inline_edit(cm) {
                                notice =
                                    Some(self.i18n.t("toast.conflict_inline_applied").to_string());
                            }
                        }
                        Some(crate::keymap::KeyAction::TextCancel) => {
                            cm.inline_editor = None;
                        }
                        Some(crate::keymap::KeyAction::TextConfirm) => ed.insert_newline(),
                        Some(crate::keymap::KeyAction::TextBackspace) => ed.backspace(),
                        Some(crate::keymap::KeyAction::TextDelete) => ed.delete_forward(),
                        Some(crate::keymap::KeyAction::TextMoveLeft) => ed.move_left(),
                        Some(crate::keymap::KeyAction::TextMoveRight) => ed.move_right(),
                        Some(crate::keymap::KeyAction::TextMoveUp) => ed.move_up(),
                        Some(crate::keymap::KeyAction::TextMoveDown) => ed.move_down(),
                        Some(crate::keymap::KeyAction::TextMoveHome) => ed.move_home(),
                        Some(crate::keymap::KeyAction::TextMoveEnd) => ed.move_end(),
                        Some(crate::keymap::KeyAction::TextComplete) => ed.insert_text("    "),
                        _ => {
                            if let KeyCode::Char(c) = key.code
                                && !ctrl
                                && !alt
                                && !c.is_control()
                            {
                                ed.insert_char(c);
                            }
                        }
                    }
                    if let Some(ed) = cm.inline_editor.as_mut() {
                        let tab_size = self.config.jbgit.diff.tab_size;
                        ed.ensure_cursor_visible_with_tab(60, 5, tab_size);
                    }
                }
                if let Some(msg) = notice {
                    self.status_notice = Some(msg);
                }
            }
            Action::ConflictInlineEditCommit => {
                if let Some(cm) = self.modal_stack.conflict_merge_mut()
                    && commit_conflict_inline_edit(cm)
                {
                    self.status_notice =
                        Some(self.i18n.t("toast.conflict_inline_applied").to_string());
                }
            }
            Action::ConflictInlineEditCancel => {
                if let Some(cm) = self.modal_stack.conflict_merge_mut() {
                    cm.inline_editor = None;
                }
            }
            Action::ConflictScroll(delta) => {
                self.scroll_pane(crate::app::ScrollPane::ConflictMerge, *delta);
            }
            Action::ConflictSaveAndStage => {
                if let Some(cm) = self.modal_stack.conflict_merge()
                    && let Some(doc) = &cm.doc
                {
                    let all_resolved = doc.unresolved_count() == 0;
                    let deletes = doc.deletes_file();
                    let path = doc.path.clone();
                    let unresolved = doc.unresolved_count();
                    if doc.side_presence == jbgit_core::ConflictSidePresence::BothDeleted
                        && !all_resolved
                    {
                        let count_s = unresolved.to_string();
                        self.status_notice = Some(self.i18n.t_fmt(
                            "toast.saved_unresolved_conflict",
                            &[("path", &path), ("count", &count_s)],
                        ));
                        return true;
                    }
                    let content = if deletes {
                        Vec::new()
                    } else {
                        doc.render_resolved().into_bytes()
                    };
                    effects.push(Effect::SaveConflictResolution {
                        path: path.clone(),
                        content,
                        stage: all_resolved,
                        delete: deletes,
                    });
                    self.status_notice = Some(if deletes {
                        self.i18n
                            .t_fmt("toast.deleted_staged_conflict", &[("path", &path)])
                    } else if all_resolved {
                        self.i18n
                            .t_fmt("toast.saved_staged_conflict", &[("path", &path)])
                    } else {
                        let count_s = unresolved.to_string();
                        self.i18n.t_fmt(
                            "toast.saved_unresolved_conflict",
                            &[("path", &path), ("count", &count_s)],
                        )
                    });
                    self.modal_stack.close_conflict_resolver();
                    if all_resolved || deletes {
                        self.on_conflict_file_resolved_from_merger(&path, effects);
                    }
                }
            }
            Action::ConflictQueueMove(delta) => {
                if let Some(cq) = self.modal_stack.conflict_queue_mut()
                    && !cq.entries.is_empty()
                {
                    let next = (cq.selected as isize + delta)
                        .clamp(0, cq.entries.len() as isize - 1)
                        as usize;
                    cq.selected = next;
                    if let Some(vh) = cq.scroll.viewport_height() {
                        cq.scroll.ensure_visible(cq.selected, cq.entries.len(), vh);
                    }
                }
            }
            Action::ConflictQueueSelect(idx) => {
                if let Some(cq) = self.modal_stack.conflict_queue_mut()
                    && !cq.entries.is_empty()
                {
                    cq.selected = (*idx).min(cq.entries.len() - 1);
                    if let Some(vh) = cq.scroll.viewport_height() {
                        cq.scroll.ensure_visible(cq.selected, cq.entries.len(), vh);
                    }
                }
            }
            Action::ConflictQueueToggleSelect => {
                if let Some(cq) = self.modal_stack.conflict_queue_mut()
                    && let Some(path) = cq.selected_entry().map(|e| e.path.clone())
                {
                    if !cq.multi_selected.remove(&path) {
                        cq.multi_selected.insert(path);
                    }
                    if cq.selected + 1 < cq.entries.len() {
                        cq.selected += 1;
                    }
                }
            }
            Action::ConflictQueueToggleSelectAll => {
                if let Some(cq) = self.modal_stack.conflict_queue_mut() {
                    if cq.multi_selected.len() == cq.entries.len() {
                        cq.multi_selected.clear();
                    } else {
                        cq.multi_selected = cq.entries.iter().map(|e| e.path.clone()).collect();
                    }
                }
            }
            Action::ConflictQueueMergeSelected => {
                let target = self.modal_stack.conflict_queue_mut().and_then(|cq| {
                    let entry = cq.selected_entry()?.clone();
                    cq.active_merge_path = Some(entry.path.clone());
                    Some(entry)
                });
                if let Some(entry) = target {
                    if entry.resolved {
                        self.status_notice = Some(self.i18n.t_fmt(
                            "toast.conflict_already_resolved_hint",
                            &[("path", &entry.path)],
                        ));
                    } else {
                        let _ = self.dispatch_git_action(
                            &Action::OpenConflictResolver(entry.path),
                            effects,
                        );
                    }
                }
            }
            Action::ConflictQueueAcceptSide(ours) => {
                let paths: Vec<String> = self
                    .modal_stack
                    .conflict_queue()
                    .map(|cq| {
                        cq.target_entries()
                            .into_iter()
                            .filter(|e| !e.resolved)
                            .map(|e| e.path.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                if paths.is_empty() {
                    self.status_notice =
                        Some(self.i18n.t("toast.conflict_queue_none_unresolved").into());
                } else {
                    self.start_git_op(GitOp::AcceptSide { paths, ours: *ours }, effects);
                }
            }
            Action::ConflictQueueRevertResolved => {
                let paths: Vec<String> = self
                    .modal_stack
                    .conflict_queue()
                    .map(|cq| {
                        cq.target_entries()
                            .into_iter()
                            .filter(|e| e.resolved)
                            .map(|e| e.path.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                if paths.is_empty() {
                    self.status_notice =
                        Some(self.i18n.t("toast.conflict_queue_none_resolved").into());
                } else {
                    self.start_git_op(GitOp::UnresolveConflict { paths }, effects);
                }
            }
            Action::ConflictQueueMergetool => {
                if let Some(path) = self
                    .modal_stack
                    .conflict_queue()
                    .and_then(|cq| cq.selected_entry().map(|e| e.path.clone()))
                {
                    effects.push(Effect::OpenExternalMergetool(path));
                }
            }
            _ => return false,
        }
        true
    }

    fn conflict_queue_side_labels(&self) -> (bool, String, String) {
        let snap = self.snapshot();
        let is_reversed = snap.is_some_and(|s| is_reverse_conflict_state(&s.state));
        if is_reversed {
            let yours = snap
                .and_then(|s| match &s.state {
                    RepositoryState::Rebase { branch, .. }
                    | RepositoryState::RebaseInteractive { branch, .. }
                    | RepositoryState::RebaseMerge { branch, .. } => branch.clone(),
                    _ => None,
                })
                .unwrap_or_else(|| "replayed".to_string());
            let theirs = snap
                .and_then(|s| s.ongoing_onto.clone())
                .unwrap_or_else(|| "onto".to_string());
            (true, yours, theirs)
        } else {
            let yours = snap
                .and_then(|s| s.head_branch.clone())
                .unwrap_or_else(|| "HEAD".to_string());
            (false, yours, "incoming".to_string())
        }
    }

    pub(crate) fn open_conflict_queue_modal(&mut self) {
        let Some(status) = self.stage_workbench.status() else {
            self.status_notice = Some(self.i18n.t("toast.no_conflicts_banner").into());
            return;
        };
        if status.conflicted.is_empty() {
            self.status_notice = Some(self.i18n.t("toast.no_conflicts_banner").into());
            return;
        }
        let (is_reversed, yours_label, theirs_label) = self.conflict_queue_side_labels();
        let entries: Vec<ConflictQueueEntry> = status
            .conflicted
            .iter()
            .map(|e| {
                let raw_label = status.conflict_labels.get(&e.path).map(String::as_str);
                let (yours_status, theirs_status) = conflict_side_statuses(raw_label, is_reversed);
                ConflictQueueEntry {
                    path: e.path.clone(),
                    yours_status,
                    theirs_status,
                    resolved: false,
                }
            })
            .collect();
        self.blur_active_pane(false);
        self.modal_stack.open_conflict_queue(ConflictQueueState {
            entries,
            selected: 0,
            multi_selected: BTreeSet::new(),
            scroll: crate::app::ScrollViewport::new(),
            is_reversed,
            yours_label,
            theirs_label,
            active_merge_path: None,
            completion_prompted: false,
        });
    }

    fn on_conflict_file_resolved_from_merger(&mut self, path: &str, effects: &mut Vec<Effect>) {
        let next_step = if let Some(cq) = self.modal_stack.conflict_queue_mut() {
            let mut resolved_idx = cq.selected;
            if let Some((idx, entry)) = cq
                .entries
                .iter_mut()
                .enumerate()
                .find(|(_, e)| e.path == path)
            {
                entry.resolved = true;
                resolved_idx = idx;
            }
            cq.multi_selected.remove(path);
            cq.active_merge_path = None;
            if let Some(next_idx) = cq.next_unresolved_after(resolved_idx) {
                cq.selected = next_idx;
                let next_path = cq.entries[next_idx].path.clone();
                cq.active_merge_path = Some(next_path.clone());
                Some(Ok(next_path))
            } else if cq.all_resolved() && !cq.completion_prompted {
                cq.completion_prompted = true;
                Some(Err(()))
            } else {
                None
            }
        } else {
            let remaining = self.stage_workbench.status().map_or(0, |s| {
                s.conflicted.iter().filter(|c| c.path != path).count()
            });
            if remaining == 0 && self.ongoing_kind().is_some() {
                Some(Err(()))
            } else {
                None
            }
        };
        match next_step {
            Some(Ok(next_path)) => {
                let _ = self.dispatch_git_action(&Action::OpenConflictResolver(next_path), effects);
            }
            Some(Err(())) => {
                self.open_all_conflicts_resolved_dialog();
            }
            None => {}
        }
    }

    pub(crate) fn open_all_conflicts_resolved_dialog(&mut self) {
        let i18n = self.i18n.clone();
        if let Some(kind) = self.ongoing_kind() {
            let kind_title = i18n.ongoing_title(kind);
            self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
                i18n.t("dialog.all_conflicts_resolved.title"),
                vec![i18n.t_fmt(
                    "dialog.all_conflicts_resolved.body_ongoing",
                    &[("kind", kind_title)],
                )],
                vec![
                    ChoiceOption::new(
                        i18n.t_fmt(
                            "dialog.all_conflicts_resolved.continue_btn",
                            &[("kind", kind_title)],
                        ),
                        Some('c'),
                        vec![
                            Action::CloseConflictQueue,
                            Action::RunGitOp(GitOp::Ongoing {
                                kind,
                                step: OngoingStep::Continue,
                            }),
                        ],
                    ),
                    ChoiceOption::new(
                        i18n.t("dialog.all_conflicts_resolved.commit_panel_btn"),
                        Some('o'),
                        vec![
                            Action::CloseConflictQueue,
                            Action::SwitchTab(WorkspaceTab::Commit),
                            Action::FocusPane(PaneId::CommitMessageEditor),
                        ],
                    ),
                    ChoiceOption::new(
                        i18n.t("dialog.all_conflicts_resolved.stay_btn"),
                        Some('s'),
                        Vec::new(),
                    ),
                ],
            )));
        } else {
            self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
                i18n.t("dialog.all_conflicts_resolved.title"),
                vec![
                    i18n.t("dialog.all_conflicts_resolved.body_commit")
                        .to_string(),
                ],
                vec![
                    ChoiceOption::new(
                        i18n.t("dialog.all_conflicts_resolved.commit_panel_btn"),
                        Some('o'),
                        vec![
                            Action::CloseConflictQueue,
                            Action::SwitchTab(WorkspaceTab::Commit),
                            Action::FocusPane(PaneId::CommitMessageEditor),
                        ],
                    ),
                    ChoiceOption::new(
                        i18n.t("dialog.all_conflicts_resolved.stay_btn"),
                        Some('s'),
                        Vec::new(),
                    ),
                ],
            )));
        }
    }

    pub(crate) fn open_special_conflict_dialog(&mut self, info: SpecialConflictInfo) {
        let i18n = self.i18n.clone();
        let (title_key, body_key) = match info.kind {
            SpecialConflictKind::Binary => (
                "dialog.special_conflict.title_binary",
                "dialog.special_conflict.body_binary",
            ),
            SpecialConflictKind::Submodule => (
                "dialog.special_conflict.title_submodule",
                "dialog.special_conflict.body_submodule",
            ),
            SpecialConflictKind::Directory => (
                "dialog.special_conflict.title_directory",
                "dialog.special_conflict.body_directory",
            ),
        };
        let format_side = |side: Option<&jbgit_core::ConflictSideInfo>| -> String {
            match side {
                Some(s) => {
                    let short = s.oid.short();
                    if info.kind == SpecialConflictKind::Submodule {
                        format!("commit {short}")
                    } else if let Some(sz) = s.size {
                        format!("{short} ({})", format_byte_size(sz))
                    } else {
                        short
                    }
                }
                None => i18n.t("dialog.special_conflict.side_deleted").to_string(),
            }
        };
        let ours_meta = format_side(info.ours.as_ref());
        let theirs_meta = format_side(info.theirs.as_ref());
        let (yours_line, theirs_line) = if info.is_reversed {
            (
                i18n.t_fmt(
                    "dialog.special_conflict.yours_rebase",
                    &[("label", &info.ours_label), ("meta", &ours_meta)],
                ),
                i18n.t_fmt(
                    "dialog.special_conflict.theirs_rebase",
                    &[("label", &info.theirs_label), ("meta", &theirs_meta)],
                ),
            )
        } else {
            (
                i18n.t_fmt(
                    "dialog.special_conflict.yours",
                    &[("label", &info.ours_label), ("meta", &ours_meta)],
                ),
                i18n.t_fmt(
                    "dialog.special_conflict.theirs",
                    &[("label", &info.theirs_label), ("meta", &theirs_meta)],
                ),
            )
        };
        let mut ours_opt = ChoiceOption::new(
            i18n.t("dialog.special_conflict.accept_yours"),
            Some('y'),
            vec![Action::RunGitOp(GitOp::AcceptSide {
                paths: vec![info.path.clone()],
                ours: true,
            })],
        )
        .detail(if info.ours.is_some() {
            ours_meta
        } else {
            i18n.t("dialog.special_conflict.delete_detail").to_string()
        });
        if info.ours.is_none() {
            ours_opt = ours_opt.danger();
        }
        let mut theirs_opt = ChoiceOption::new(
            i18n.t("dialog.special_conflict.accept_theirs"),
            Some('t'),
            vec![Action::RunGitOp(GitOp::AcceptSide {
                paths: vec![info.path.clone()],
                ours: false,
            })],
        )
        .detail(if info.theirs.is_some() {
            theirs_meta
        } else {
            i18n.t("dialog.special_conflict.delete_detail").to_string()
        });
        if info.theirs.is_none() {
            theirs_opt = theirs_opt.danger();
        }
        let options = vec![
            ours_opt,
            theirs_opt,
            ChoiceOption::new(
                i18n.t("dialog.special_conflict.open_mergetool"),
                Some('m'),
                vec![Action::OpenExternalMergetool(info.path.clone())],
            ),
            ChoiceOption::new(i18n.cancel(), Some('c'), Vec::new()),
        ];
        self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
            i18n.t_fmt(title_key, &[("path", &info.path)]),
            vec![i18n.t(body_key).to_string(), yours_line, theirs_line],
            options,
        )));
    }
}

/// Applies the open inline editor's lines to its conflict block as a custom
/// resolution and advances to the next block. Returns `false` when no inline
/// editor is open.
fn commit_conflict_inline_edit(cm: &mut ConflictMergeState) -> bool {
    let Some(edited) = cm.inline_editor.take() else {
        return false;
    };
    if let Some(doc) = &mut cm.doc {
        doc.set_choice(edited.block_idx, ConflictChoice::Custom(edited.lines));
        if edited.block_idx + 1 < doc.conflict_count {
            cm.selected_block = edited.block_idx + 1;
            cm.ensure_selected_block_visible();
        }
    }
    true
}
