mod annotate;
mod file_history;
mod push;
mod reflog;

use std::time::Instant;

use jbgit_core::{PaneId, RefreshScope, SplitAxis, SplitterId, WorkspaceTab};

use crate::log_view::{
    DiffPreviewDock, FilterBarItem, FilterField, LogDispatchCtx, LogReconcileCtx, ReflogFocus,
};

use super::{
    Action, AppState, DiffScope, Effect, ModalLayer, PopupKind, ScrollPane, initial_menu_selection,
};

impl AppState {
    pub(crate) fn open_filter_editor_action(&self, field: FilterField) -> Action {
        let mut initial_query = self.log.filter.field_expr(field);
        if !initial_query.is_empty() {
            match field {
                FilterField::User => initial_query.push_str(", "),
                _ => initial_query.push(' '),
            }
        }
        Action::OpenPopup {
            kind: PopupKind::FilterEditor(field),
            initial_query,
        }
    }

    pub(crate) fn open_presentation_menu_action(&self) -> Action {
        let anchor = self
            .hit_registry
            .find(|t| matches!(t, crate::hit_test::HitTarget::FilterPresentation))
            .map(|r| (r.rect.x, r.rect.y.saturating_add(1)))
            .unwrap_or_else(|| (self.terminal_area.right().saturating_sub(24), 4));
        Action::OpenContextMenu {
            anchor,
            items: crate::input::presentation_menu_items(self),
            depth: 0,
        }
    }

    pub(crate) fn active_splitter_for_axis(&self, axis: SplitAxis) -> Option<SplitterId> {
        match self.modal_stack.last() {
            Some(ModalLayer::FileHistory(_)) => Some(match axis {
                SplitAxis::Horizontal => SplitterId::FileHistoryHorizontal,
                SplitAxis::Vertical => SplitterId::FileHistoryVertical,
            }),
            Some(ModalLayer::Reflog(rf)) => Some(match axis {
                SplitAxis::Horizontal => SplitterId::ReflogHorizontal,
                SplitAxis::Vertical => {
                    if rf.focus == ReflogFocus::Entries {
                        SplitterId::ReflogVertical
                    } else {
                        SplitterId::ReflogRightVertical
                    }
                }
            }),
            Some(_) => None,
            None => match (self.active_tab, axis) {
                (WorkspaceTab::Commit, SplitAxis::Horizontal) => {
                    Some(SplitterId::CommitMainHorizontal)
                }
                (WorkspaceTab::Commit, SplitAxis::Vertical) => Some(SplitterId::CommitLeftVertical),
                (WorkspaceTab::Log, SplitAxis::Horizontal) => {
                    if self.focused_pane == PaneId::LogBranchesTree
                        && !self.log.branches.is_collapsed(self.terminal_area.width)
                    {
                        Some(SplitterId::LogLeftHorizontal)
                    } else if self.focused_pane == PaneId::LogDetailsDiff
                        && self.log_diff_is_visible()
                        && self.log.details.diff_dock == DiffPreviewDock::Right
                    {
                        Some(SplitterId::LogDiffRightHorizontal)
                    } else {
                        Some(SplitterId::LogRightHorizontal)
                    }
                }
                (WorkspaceTab::Log, SplitAxis::Vertical) => {
                    if self.focused_pane == PaneId::LogDetailsDiff
                        && self.log_diff_is_visible()
                        && self.log.details.diff_dock == DiffPreviewDock::Bottom
                    {
                        Some(SplitterId::LogDiffBottomVertical)
                    } else {
                        Some(SplitterId::LogDetailsVertical)
                    }
                }
                (WorkspaceTab::Stash, SplitAxis::Horizontal) => {
                    Some(SplitterId::StashMainHorizontal)
                }
                (WorkspaceTab::Stash, SplitAxis::Vertical) => {
                    Some(SplitterId::StashPreviewVertical)
                }
                (WorkspaceTab::Console, SplitAxis::Horizontal) => {
                    Some(SplitterId::ConsoleMainHorizontal)
                }
                (WorkspaceTab::Console, SplitAxis::Vertical) => None,
            },
        }
    }

    fn reset_active_view_splitters(&mut self) {
        let ids: &[SplitterId] = match self.modal_stack.last() {
            Some(ModalLayer::FileHistory(_)) => &[
                SplitterId::FileHistoryHorizontal,
                SplitterId::FileHistoryVertical,
            ],
            Some(ModalLayer::Reflog(_)) => &[
                SplitterId::ReflogHorizontal,
                SplitterId::ReflogVertical,
                SplitterId::ReflogRightVertical,
            ],
            Some(_) => &[],
            None => match self.active_tab {
                WorkspaceTab::Commit => &[
                    SplitterId::CommitMainHorizontal,
                    SplitterId::CommitLeftVertical,
                ],
                WorkspaceTab::Log => &[
                    SplitterId::LogLeftHorizontal,
                    SplitterId::LogRightHorizontal,
                    SplitterId::LogDetailsVertical,
                    SplitterId::LogDiffRightHorizontal,
                    SplitterId::LogDiffBottomVertical,
                ],
                WorkspaceTab::Stash => &[
                    SplitterId::StashMainHorizontal,
                    SplitterId::StashPreviewVertical,
                ],
                WorkspaceTab::Console => &[SplitterId::ConsoleMainHorizontal],
            },
        };
        for &id in ids {
            self.splitters.reset(id);
        }
    }

    fn handle_mouse_move(&mut self, col: u16, row: u16) {
        self.hover_pos = Some((col, row));
        let next_target = self
            .hit_registry
            .hit_test(col, row)
            .map(|r| r.target.clone());
        let mut changed = false;
        if let Some(crate::hit_test::HitTarget::MenuItem {
            menu_depth,
            item_idx,
        }) = &next_target
        {
            let now = self.now();
            if self
                .modal_stack
                .apply_menu_hover(*menu_depth, *item_idx, now, &mut self.menu_hover)
            {
                changed = true;
            }
        }
        if let Some(crate::hit_test::HitTarget::BranchPopupRow(idx)) = &next_target
            && let Some(ModalLayer::BranchesPopup { selected, .. }) = self.modal_stack.last_mut()
            && *selected != *idx
        {
            *selected = *idx;
            changed = true;
        }
        if next_target != self.hover_target {
            let visual_change = self
                .hover_target
                .as_ref()
                .is_some_and(|t| t.has_visual_hover())
                || next_target.as_ref().is_some_and(|t| t.has_visual_hover());
            self.hover_target = next_target;
            changed |= visual_change;
        }
        if changed {
            self.needs_redraw = true;
        }
    }

    pub fn dispatch(&mut self, action: Action) -> Vec<Effect> {
        // Updating the drag anchor or viewport alone doesn't invalidate Git
        // data. Only the accompanying selection action needs reconciliation.
        match action {
            Action::MouseMove { col, row } => {
                self.handle_mouse_move(col, row);
                return Vec::new();
            }
            Action::SetDragState(drag) => {
                self.drag_state = drag;
                self.needs_redraw = true;
                return Vec::new();
            }
            Action::SetListOffset(target, offset) => {
                self.set_list_offset(target, offset);
                self.needs_redraw = true;
                return Vec::new();
            }
            Action::ScrollListViewport(target, offset) => {
                self.scroll_list_viewport(target, offset);
                self.needs_redraw = true;
                return Vec::new();
            }
            Action::ScrollPaneTo(pane, offset) => {
                self.set_pane_scroll(pane, offset);
                self.needs_redraw = true;
                return Vec::new();
            }
            _ => {}
        }
        if matches!(
            action,
            Action::ToggleBranchesPane
                | Action::DiffCycleDock
                | Action::ToggleDiffPreview
                | Action::ZoomDiff(_)
                | Action::ResetSplitter(_)
                | Action::AdjustSplitter { .. }
                | Action::ResetViewSplitters
        ) {
            self.hover_target = None;
        }
        let close_focused_preview = matches!(action, Action::ToggleDiffPreview)
            && self.active_tab == WorkspaceTab::Log
            && self.focused_pane == PaneId::LogDetailsDiff
            && self.log_diff_is_visible()
            && !self.log.details.diff.zoomed;
        let mut effects = Vec::new();
        self.needs_redraw = true;
        self.ensure_graph_cache();
        let snap = self.repo_snapshot.clone();
        let width = self.terminal_area.width;

        match action {
            Action::Quit => {
                self.should_quit = true;
                effects.push(Effect::Quit);
            }
            Action::SwitchTab(tab) => {
                self.set_focus(tab, tab.default_pane());
                if tab == WorkspaceTab::Commit {
                    effects.push(Effect::RequestCommitPrecheck);
                }
            }
            Action::CycleFocus { reverse } => {
                if let Some(pane) = self.focus_target(reverse) {
                    self.set_focus(self.active_tab, pane);
                }
            }
            Action::FocusPane(mut pane) => {
                if self.active_tab == WorkspaceTab::Log
                    && matches!(pane, PaneId::LogChangesTree | PaneId::LogDetailsDiff)
                    && let Some(body) = self.log_body
                {
                    use crate::views::log;
                    if !log::log_pane_is_visible(self, pane, body) {
                        pane = log::log_focus_fallback(self, pane, body);
                    }
                }
                self.set_focus(self.active_tab, pane);
            }
            Action::FocusLogDiff => {
                if self.active_tab == WorkspaceTab::Log && self.log_diff_is_visible() {
                    self.set_focus(WorkspaceTab::Log, PaneId::LogDetailsDiff);
                }
            }
            Action::ToggleGlyphMode => {
                self.glyph_mode = self.glyph_mode.toggle();
                self.status_notice = Some(
                    self.i18n
                        .t_fmt("toast.glyph_mode", &[("mode", self.glyph_mode.label())]),
                );
            }
            Action::ToggleCompactRefs => {
                return self.dispatch(Action::TogglePresentation(
                    crate::log_view::PresentationToggle::CompactRefs,
                ));
            }
            Action::ToggleTagNames => {
                return self.dispatch(Action::TogglePresentation(
                    crate::log_view::PresentationToggle::ShowTagNames,
                ));
            }
            Action::RefreshAll => {
                self.loading_snapshot = true;
                self.clear_in_flight_requests();
                self.diff_caches.clear_worktree_blames();
                self.invalidate_worktree_diffs(&mut effects);
                effects.push(Effect::RefreshRepoAndStage);
            }
            Action::GoToParentSmart => {
                let candidates = self
                    .log
                    .graph
                    .parent_candidates(self.repo_snapshot.as_ref());
                if candidates.len() >= 2 {
                    self.push_modal(ModalLayer::ChooseParent { selected: 0 });
                } else {
                    effects.extend(self.dispatch(Action::GoToParent(0)));
                }
            }
            Action::GoToChild => {
                let candidates = self.log.graph.child_candidates(self.repo_snapshot.as_ref());
                if candidates.len() >= 2 {
                    self.push_modal(ModalLayer::ChooseChild { selected: 0 });
                } else {
                    let snap = self.repo_snapshot.clone();
                    let now = self.now();
                    let width = self.terminal_area.width;
                    let restore_filter_key = self.log_restore_filter_key();
                    let mut lctx = LogDispatchCtx {
                        snap: snap.as_ref(),
                        branch_colors: &self.branch_colors,
                        diff_caches: &self.diff_caches,
                        i18n: &self.i18n,
                        restore_filter_key: &restore_filter_key,
                        now,
                        width,
                        async_graph_enabled: self.async_graph_enabled,
                        focused_pane: &mut self.focused_pane,
                        status_notice: &mut self.status_notice,
                        effects: &mut effects,
                    };
                    let _ = self.log.dispatch(&Action::GoToChild, &mut lctx);
                }
            }
            Action::OpenCommitMessageModal => {
                let single = self
                    .log
                    .details
                    .current_bundle(&self.diff_caches)
                    .and_then(|b| (b.details.len() == 1).then(|| b.details[0].clone()));
                let fallback = self.log_commit_at(self.log.graph.selected_idx).cloned();
                if let Some(d) = single {
                    let subject = d.message.lines().next().unwrap_or("").to_string();
                    self.push_modal(ModalLayer::CommitMessage {
                        oid: d.oid,
                        subject,
                        message: d.message.into(),
                        scroll: super::ScrollViewport::new(),
                    });
                } else if let Some(c) = fallback {
                    let msg = if c.body.is_empty() {
                        c.subject.clone()
                    } else {
                        format!("{}\n\n{}", c.subject, c.body)
                    };
                    self.push_modal(ModalLayer::CommitMessage {
                        oid: c.oid,
                        subject: c.subject,
                        message: msg.into(),
                        scroll: super::ScrollViewport::new(),
                    });
                }
            }
            Action::OpenCommitLinks => self.open_commit_links(),
            Action::MoveCommitLink(delta) => {
                if let Some(ModalLayer::CommitLinks { targets, selected }) =
                    self.modal_stack.last_mut()
                {
                    *selected = selected
                        .saturating_add_signed(delta)
                        .min(targets.len().saturating_sub(1));
                }
            }
            Action::FollowCommitLink(index) => {
                if let Some(ModalLayer::CommitLinks { targets, .. }) = self.modal_stack.last()
                    && let Some(&oid) = targets.get(index)
                {
                    self.modal_stack.pop();
                    if matches!(
                        self.modal_stack.last(),
                        Some(ModalLayer::CommitMessage { .. })
                    ) {
                        self.modal_stack.pop();
                    }
                    effects.extend(self.dispatch(Action::JumpToCommit(oid)));
                }
            }
            Action::ScrollCommitMessageModal(delta) => {
                self.scroll_pane(ScrollPane::CommitMessageModal, delta);
            }
            Action::ScrollRebaseDiff(delta) => {
                self.scroll_pane(ScrollPane::RebaseDiff, delta);
            }
            Action::LoadMoreCommits => {
                let has_more = self
                    .repo_snapshot
                    .as_ref()
                    .is_some_and(|s| s.has_more_commits);
                if !has_more {
                    self.status_notice = Some(self.i18n.t("toast.log_no_more_commits").to_string());
                } else if !self.loading_more_commits {
                    self.loading_more_commits = true;
                    self.loading_snapshot = true;
                    effects.push(Effect::LoadMoreCommits);
                }
            }
            Action::OpenPopup {
                kind,
                initial_query,
            } => {
                self.push_modal(ModalLayer::from_popup_kind(kind, initial_query));
            }
            Action::OpenContextMenu {
                anchor,
                items,
                depth,
            } => {
                if !items.is_empty() {
                    let selected = initial_menu_selection(&items);
                    self.menu_hover = None;
                    self.push_modal(ModalLayer::ContextMenu {
                        anchor,
                        items,
                        selected,
                        depth,
                        parent: None,
                    });
                }
            }
            Action::OpenContextMenuForTarget { target, anchor } => {
                let pre = crate::input::preselect_actions_for_menu_target(&target, self);
                for a in pre {
                    effects.extend(self.dispatch(a));
                }
                if let Some(items) = crate::input::build_menu_items_for_target(&target, self)
                    && !items.is_empty()
                {
                    effects.extend(self.dispatch(Action::OpenContextMenu {
                        anchor,
                        items,
                        depth: 0,
                    }));
                }
            }
            Action::SetPendingKeySequence(seq) => {
                self.pending_keys = seq;
                self.pending_key_at = Some(self.now());
            }
            Action::ClearPendingKeySequence => {
                self.pending_keys.clear();
                self.pending_key_at = None;
            }
            Action::ModalPaste(text) => {
                let Some(top) = self.modal_stack.last_mut() else {
                    return effects;
                };
                match top {
                    ModalLayer::ConflictResolver(cm) => {
                        let tab_size = self.config.jbgit.diff.tab_size;
                        if let Some(ed) = &mut cm.inline_editor {
                            ed.insert_text(&text);
                            ed.ensure_cursor_visible_with_tab(60, 5, tab_size);
                        }
                    }
                    ModalLayer::CloneRepo(cd) => {
                        cd.apply(crate::repo_lifecycle::CloneDialogAction::Paste(text));
                    }
                    ModalLayer::Dialog(d) => match d.as_mut() {
                        crate::dialogs::Dialog::Credential(c) => c.push_str(&text),
                        crate::dialogs::Dialog::Input(inp) => {
                            let clean: String =
                                text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
                            if !clean.is_empty() {
                                if inp.selected_all {
                                    inp.value.clear();
                                    inp.selected_all = false;
                                }
                                inp.value.push_str(&clean);
                            }
                        }
                        crate::dialogs::Dialog::NewBranch(nb)
                            if nb.focused == crate::dialogs::NewBranchField::Name =>
                        {
                            let clean: String =
                                text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
                            if !clean.is_empty() {
                                nb.push_str(&clean);
                            }
                        }
                        crate::dialogs::Dialog::StashPush(sp)
                            if sp.focused == crate::dialogs::StashPushField::Message =>
                        {
                            let clean: String =
                                text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
                            if !clean.is_empty() {
                                if sp.selected_all {
                                    sp.message.clear();
                                    sp.selected_all = false;
                                }
                                sp.message.push_str(&clean);
                            }
                        }
                        crate::dialogs::Dialog::Message(msg) => {
                            msg.scroll = None;
                            let norm = text.replace("\r\n", "\n").replace('\r', "\n");
                            if !norm.is_empty() {
                                msg.insert_str(&norm);
                            }
                        }
                        crate::dialogs::Dialog::Merge(m) if m.editing_message() => {
                            let norm = text.replace("\r\n", "\n").replace('\r', "\n");
                            if !norm.is_empty() {
                                m.push_message(&norm);
                            }
                        }
                        crate::dialogs::Dialog::Identity(id) => {
                            let clean: String =
                                text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
                            if !clean.is_empty() {
                                match id.focused {
                                    crate::dialogs::IdentityField::Name => {
                                        if id.selected_all {
                                            id.name.clear();
                                            id.selected_all = false;
                                        }
                                        id.name.push_str(&clean);
                                    }
                                    crate::dialogs::IdentityField::Email => {
                                        if id.selected_all {
                                            id.email.clear();
                                            id.selected_all = false;
                                        }
                                        id.email.push_str(&clean);
                                    }
                                    crate::dialogs::IdentityField::Global => {}
                                }
                            }
                        }
                        crate::dialogs::Dialog::Pull(p) if p.editing_branch() => {
                            let clean: String = text
                                .chars()
                                .filter(|c| *c != '\n' && *c != '\r' && !c.is_control())
                                .collect();
                            if !clean.is_empty() {
                                p.push_branch(&clean);
                            }
                        }
                        crate::dialogs::Dialog::Rebase(r) if r.editing_text() => {
                            let clean: String = text
                                .chars()
                                .filter(|c| *c != '\n' && *c != '\r' && !c.is_control())
                                .collect();
                            if !clean.is_empty() {
                                r.push_text(&clean);
                            }
                        }
                        crate::dialogs::Dialog::CreatePatch(cp) if cp.editing_path() => {
                            let clean: String =
                                text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
                            if !clean.is_empty() {
                                cp.push_path(&clean);
                            }
                        }
                        _ => {}
                    },
                    ModalLayer::BranchesPopup { .. }
                    | ModalLayer::ShortcutsHelp { .. }
                    | ModalLayer::FilterEditor { .. }
                    | ModalLayer::GoToRevision { .. }
                    | ModalLayer::CommitHistory { .. } => {
                        let kind = top.popup_kind().expect("popup kind");
                        let (q_ref, sel) = top.popup_query_and_selected().unwrap_or(("", 0));
                        let clean: String =
                            text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
                        if !clean.is_empty() {
                            let mut next_q = q_ref.to_string();
                            next_q.push_str(&clean);
                            let next_sel = match kind {
                                PopupKind::BranchesQuickView => {
                                    crate::branches_popup::first_selectable_row(self, &next_q)
                                }
                                PopupKind::ShortcutsHelp => {
                                    let rows = crate::keymap::build_help_rows(self, &next_q);
                                    crate::keymap::first_help_entry(&rows)
                                }
                                PopupKind::FilterEditor(_)
                                | PopupKind::GoToRevision
                                | PopupKind::CommitHistory => 0,
                                _ => sel,
                            };
                            if let Some(top) = self.modal_stack.last_mut() {
                                top.set_popup_state(next_q, next_sel);
                            }
                        }
                    }
                    ModalLayer::RepoSwitcher(rs) => {
                        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                        if !clean.is_empty() {
                            rs.query.push_str(&clean);
                            rs.selected = 0;
                        }
                    }
                    ModalLayer::Annotate(ann) => {
                        if ann.diff.search.editing {
                            if let Some((prefix, last)) = split_diff_search_paste(&text) {
                                ann.diff.search.push_str(&prefix);
                                let action = Action::DiffSearchChar(DiffScope::Annotate, last);
                                effects.extend(self.dispatch(action));
                            }
                        } else if let Some(buf) = ann.goto_line_input.as_mut() {
                            for ch in text.chars().filter(|c| c.is_ascii_digit()) {
                                if buf.len() < 9 {
                                    buf.push(ch);
                                }
                            }
                        }
                    }
                    ModalLayer::FileHistory(fh) if fh.search_editing => {
                        fh.search_paste(&text);
                    }
                    ModalLayer::FileHistory(fh) if fh.diff.search.editing => {
                        if let Some((prefix, last)) = split_diff_search_paste(&text) {
                            fh.diff.search.push_str(&prefix);
                            let action = Action::DiffSearchChar(DiffScope::FileHistory, last);
                            effects.extend(self.dispatch(action));
                        }
                    }
                    ModalLayer::Reflog(rf) if rf.diff.search.editing => {
                        if let Some((prefix, last)) = split_diff_search_paste(&text) {
                            rf.diff.search.push_str(&prefix);
                            let action = Action::DiffSearchChar(DiffScope::Reflog, last);
                            effects.extend(self.dispatch(action));
                        }
                    }
                    ModalLayer::PushDialog(pd) if pd.diff.search.editing => {
                        if let Some((prefix, last)) = split_diff_search_paste(&text) {
                            pd.diff.search.push_str(&prefix);
                            let action = Action::DiffSearchChar(DiffScope::Push, last);
                            effects.extend(self.dispatch(action));
                        }
                    }
                    ModalLayer::PushDialog(pd) if pd.editing_target => {
                        let clean: String = text
                            .chars()
                            .filter(|c| *c != '\n' && *c != '\r' && !c.is_control())
                            .collect();
                        if !clean.is_empty() {
                            pd.push_target_text(&clean);
                        }
                    }
                    ModalLayer::TreeBrowser(tb) if tb.search_open => {
                        let chars: Vec<char> = text
                            .chars()
                            .filter(|c| *c != '\n' && *c != '\r' && !c.is_control())
                            .collect();
                        for ch in chars {
                            tb.apply(&crate::tree_browser::TreeBrowserAction::SearchInput(ch));
                        }
                    }
                    ModalLayer::ApplyPatch(ap) if ap.editing_dir.is_some() => {
                        let clean: String = text
                            .chars()
                            .filter(|c| *c != '\n' && *c != '\r' && !c.is_control())
                            .collect();
                        if !clean.is_empty()
                            && let Some(buf) = ap.editing_dir.as_mut()
                        {
                            buf.push_str(&clean);
                        }
                    }
                    _ => {}
                }
            }
            Action::ScrollListViewport(..) | Action::ScrollPaneTo(..) => {}
            Action::ClickMessage { col, row } => {
                if let Some(ModalLayer::Dialog(d)) = self.modal_stack.last_mut()
                    && let crate::dialogs::Dialog::Message(msg) = d.as_mut()
                {
                    msg.click(col, row);
                }
            }
            Action::ScrollMessageTo(offset) => {
                if let Some(ModalLayer::Dialog(d)) = self.modal_stack.last_mut() {
                    match d.as_mut() {
                        crate::dialogs::Dialog::Message(msg) => msg.scroll = Some(offset),
                        crate::dialogs::Dialog::Credential(c) if c.host_key_confirm => {
                            c.prompt_scroll = Some(offset)
                        }
                        _ => {}
                    }
                }
            }
            Action::RebaseSelectFile(idx) => {
                if let Some(ModalLayer::Dialog(d)) = self.modal_stack.last_mut()
                    && let crate::dialogs::Dialog::RebaseTodo(todo) = d.as_mut()
                {
                    let max_idx = todo
                        .desired_details_key()
                        .and_then(|k| self.diff_caches.details.peek(&k))
                        .map_or(0, |b| b.changes.len().saturating_sub(1));
                    todo.selected_file = idx.min(max_idx);
                    self.sync_rebase_todo_preview(&mut effects);
                }
            }
            Action::DialogKey(key) => {
                let i18n = self.i18n.clone();
                let outcome = match self.modal_stack.last_mut() {
                    Some(ModalLayer::Dialog(d)) => {
                        if let crate::dialogs::Dialog::Message(msg) = d.as_mut() {
                            msg.scroll = None;
                        }
                        crate::dialogs::route_dialog_key(d, &key, &i18n, &self.config.keymap)
                    }
                    _ => crate::dialogs::DialogKey::None,
                };
                match outcome {
                    crate::dialogs::DialogKey::None | crate::dialogs::DialogKey::Redraw => {
                        self.sync_rebase_todo_preview(&mut effects);
                    }
                    crate::dialogs::DialogKey::Cancel => {
                        effects.extend(self.dispatch(Action::PopModal));
                    }
                    crate::dialogs::DialogKey::Confirm => {
                        effects.extend(self.dispatch(Action::DialogConfirm));
                    }
                    crate::dialogs::DialogKey::Actions(acts) => {
                        for a in acts {
                            effects.extend(self.dispatch(a));
                        }
                        self.sync_rebase_todo_preview(&mut effects);
                    }
                }
            }
            Action::DialogSelectOption { idx, confirm } => {
                if let Some(ModalLayer::Dialog(d)) = self.modal_stack.last_mut() {
                    match d.as_mut() {
                        crate::dialogs::Dialog::Choice(c) => {
                            c.selected = idx.min(c.options.len().saturating_sub(1));
                        }
                        crate::dialogs::Dialog::RebaseTodo(r) => {
                            r.select_entry(idx);
                        }
                        crate::dialogs::Dialog::Merge(m) => {
                            let rows = crate::dialogs::MergeDialogRow::ALL;
                            m.selected = idx.min(rows.len() - 1);
                            m.selected_all = false;
                            let row = m.row();
                            if row != crate::dialogs::MergeDialogRow::Message {
                                m.toggle(row, true);
                            }
                        }
                        crate::dialogs::Dialog::Identity(id) => {
                            id.focused = match idx {
                                0 => crate::dialogs::IdentityField::Name,
                                _ => crate::dialogs::IdentityField::Email,
                            };
                            id.selected_all = false;
                        }
                        crate::dialogs::Dialog::Pull(p) => {
                            let rows = crate::dialogs::PullDialogRow::ALL;
                            p.selected = idx.min(rows.len() - 1);
                            p.selected_all = false;
                            let row = p.row();
                            if row != crate::dialogs::PullDialogRow::Branch {
                                p.toggle(row, true);
                            }
                        }
                        crate::dialogs::Dialog::Rebase(r) => {
                            let rows = crate::dialogs::RebaseDialogRow::ALL;
                            r.selected = idx.min(rows.len() - 1);
                            r.selected_all = false;
                            let row = r.row();
                            if !row.is_text() {
                                r.toggle(row, true);
                            }
                        }
                        crate::dialogs::Dialog::CreatePatch(cp) => {
                            let rows = crate::dialogs::CreatePatchRow::ALL;
                            let target = idx.min(rows.len() - 1);
                            if cp.to_clipboard
                                && rows[target] == crate::dialogs::CreatePatchRow::Path
                            {
                                return effects;
                            }
                            cp.selected = target;
                            cp.selected_all = false;
                            let row = cp.row();
                            if row != crate::dialogs::CreatePatchRow::Path {
                                cp.toggle(row);
                            }
                        }
                        crate::dialogs::Dialog::NewBranch(nb) => {
                            nb.selected_all = false;
                            match idx {
                                0 => {
                                    nb.focused = crate::dialogs::NewBranchField::Checkout;
                                    nb.checkout = !nb.checkout;
                                }
                                1 => {
                                    nb.focused = crate::dialogs::NewBranchField::Overwrite;
                                    nb.overwrite = !nb.overwrite;
                                }
                                2 => {
                                    nb.focused = crate::dialogs::NewBranchField::Track;
                                    nb.track = !nb.track;
                                }
                                3 => {
                                    nb.focused = crate::dialogs::NewBranchField::AutoSanitize;
                                    nb.auto_sanitize = !nb.auto_sanitize;
                                }
                                _ => {}
                            }
                        }
                        crate::dialogs::Dialog::StashPush(sp) => {
                            sp.selected_all = false;
                            match idx {
                                0 => {
                                    sp.focused = crate::dialogs::StashPushField::IncludeUntracked;
                                    sp.include_untracked = !sp.include_untracked;
                                }
                                1 => {
                                    sp.focused = crate::dialogs::StashPushField::KeepIndex;
                                    sp.keep_index = !sp.keep_index;
                                }
                                2 if !sp.selected_paths.is_empty() => {
                                    sp.focused = crate::dialogs::StashPushField::OnlySelected;
                                    sp.only_selected = !sp.only_selected;
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
                self.sync_rebase_todo_preview(&mut effects);
                if confirm {
                    effects.extend(self.dispatch(Action::DialogConfirm));
                }
            }
            Action::DialogToggleCheckbox => {
                if let Some(ModalLayer::Dialog(d)) = self.modal_stack.last_mut() {
                    match d.as_mut() {
                        crate::dialogs::Dialog::Input(i) => {
                            if let Some((_, on)) = i.checkbox.as_mut() {
                                *on = !*on;
                            }
                        }
                        crate::dialogs::Dialog::Choice(c) => {
                            if let Some(cb) = c.checkbox.as_mut() {
                                cb.checked = !cb.checked;
                            }
                        }
                        crate::dialogs::Dialog::Identity(id) => {
                            id.global = !id.global;
                            id.focused = crate::dialogs::IdentityField::Global;
                            id.selected_all = false;
                        }
                        _ => {}
                    }
                }
            }
            Action::DialogToggleSecondaryCheckbox => {
                if let Some(ModalLayer::Dialog(d)) = self.modal_stack.last_mut()
                    && let crate::dialogs::Dialog::Input(i) = d.as_mut()
                    && let Some((_, on)) = i.secondary_checkbox.as_mut()
                {
                    *on = !*on;
                }
            }
            Action::PopupSetState { query, selected } => {
                if let Some(top) = self.modal_stack.last_mut() {
                    top.set_popup_state(query, selected);
                }
            }
            Action::PopupSelectCandidate(selected) => {
                if let Some(top) = self.modal_stack.last_mut() {
                    top.select_popup_candidate(selected);
                }
            }
            Action::ContextMenuSetSelected { depth, idx } => {
                if let Some(ModalLayer::ContextMenu {
                    depth: d,
                    selected,
                    items,
                    ..
                }) = self.modal_stack.last_mut()
                    && *d == depth
                    && idx < items.len()
                {
                    self.menu_hover = None;
                    *selected = idx;
                }
            }
            Action::ContextMenuActivateItem { depth, idx } => {
                while matches!(
                    self.modal_stack.last(),
                    Some(ModalLayer::ContextMenu { depth: d, .. }) if *d > depth
                ) {
                    self.modal_stack.pop();
                }
                self.menu_hover = None;
                if let Some(ModalLayer::ContextMenu {
                    selected, items, ..
                }) = self.modal_stack.last_mut()
                    && idx < items.len()
                {
                    *selected = idx;
                }
                let follow = crate::input::activate_top_menu_item(self, idx);
                for a in follow {
                    effects.extend(self.dispatch(a));
                }
            }
            Action::MouseMove { .. } => {
                unreachable!("fast-pathed before ensure_graph_cache");
            }
            Action::MouseRecordClick { col, row } => {
                self.last_click = Some(super::ClickRecord {
                    at: self.now(),
                    col,
                    row,
                });
            }
            Action::DragSplitter { col, row } => {
                if let Some(super::DragState::Splitter {
                    splitter_id,
                    axis,
                    container,
                }) = self.drag_state
                {
                    self.splitters
                        .update_from_pointer(splitter_id, axis, container, col, row);
                }
            }
            Action::StageDiffSelectLine { row_idx, extend } => {
                self.stage_workbench.select_diff_line(row_idx, extend);
            }
            Action::StageDiffClearVisualAnchor => {
                self.stage_workbench.clear_visual_anchor();
            }
            Action::StageClearBracketJump => {
                self.stage_workbench.clear_bracket_jump();
            }
            Action::CommitEditorFocusBody => {
                self.stage_workbench.focus_author_done();
                self.focused_pane = PaneId::CommitMessageEditor;
            }
            Action::PopModal => {
                self.menu_hover = None;
                // Do not allow backdrop click / PopModal to orphan an in-flight clone
                // or dismiss the only Welcome screen when no repository is bound.
                match self.modal_stack.last() {
                    Some(ModalLayer::CloneRepo(cd)) if cd.cloning => {
                        return effects;
                    }
                    Some(ModalLayer::Welcome(_))
                        if self.repo_snapshot.is_none() && self.modal_stack.len() == 1 =>
                    {
                        return effects;
                    }
                    _ => {}
                }
                if !self.answer_credential(false) {
                    self.modal_stack.pop();
                }
                if self.modal_stack.annotate().is_none() {
                    self.blame_syntax.invalidate();
                }
                if self.modal_stack.file_history().is_none() {
                    self.range_syntax.invalidate();
                }
            }
            Action::PopContextMenus => {
                self.menu_hover = None;
                self.modal_stack.dismiss_context_menus();
            }
            Action::WithStageSelection { expected, action } => {
                let wb = &self.stage_workbench;
                if wb.status().is_some_and(|status| {
                    wb.collect_targets_for_action(wb.selected_idx(), status, |_| true)
                        == expected.as_ref()
                }) {
                    return self.dispatch(*action);
                }
                self.status_notice = Some(self.i18n.t("toast.stage_selection_changed").to_string());
            }
            Action::DiscardTargetsConfirmed(targets) => {
                self.stage_workbench.invalidate_paths(&targets);
                self.stage_workbench
                    .clear_rollback_undo_for_targets(&targets);
                effects.push(Effect::DiscardTargets(targets));
            }
            Action::ExecuteCommitConfirmed(req) => {
                self.stage_workbench.begin_commit_confirmed(&req.message);
                effects.push(Effect::ExecuteCommit(req));
            }
            Action::CommitCrlfResolve {
                mut request,
                fix_autocrlf,
                disable_warning,
            } => {
                if disable_warning {
                    self.config.jbgit.commit.warn_crlf = false;
                    let workdir = self.current_workdir();
                    if self.repo_snapshot.is_some() && workdir.is_dir() {
                        super::spawn_background_io("jbgit-cfg-writer", move || {
                            let _ = crate::config::AppConfig::persist_repo_commit_warn_crlf(
                                &workdir, false,
                            );
                        });
                    }
                }
                request.check_crlf = false;
                request.fix_autocrlf = fix_autocrlf;
                self.stage_workbench
                    .begin_commit_confirmed(&request.message);
                effects.push(Effect::ExecuteCommit(request));
            }
            Action::RetryCliCommand {
                args,
                stdin_payload,
                env,
                is_read_only,
                refresh_after,
            } => {
                effects.push(Effect::RunCli {
                    args,
                    stdin_payload,
                    env,
                    is_read_only,
                    refresh_after,
                });
            }
            Action::ResetSplitter(id) => {
                self.splitters.reset(id);
            }
            Action::AdjustSplitter { axis, delta } => {
                if let Some(id) = self.active_splitter_for_axis(axis) {
                    let container = self.splitter_containers.get(&id).map(|(_, rect)| *rect);
                    self.splitters.step_by_cells(id, axis, container, delta);
                }
            }
            Action::ResetViewSplitters => {
                self.reset_active_view_splitters();
            }
            Action::FilterBarActivate => {
                let Some(item) = self.log.filter.bar_focus else {
                    return effects;
                };
                match item {
                    FilterBarItem::Text => {}
                    FilterBarItem::Regex => {
                        effects.extend(self.dispatch(Action::ToggleFilterRegex));
                    }
                    FilterBarItem::Case => {
                        effects.extend(self.dispatch(Action::ToggleFilterCase));
                    }
                    FilterBarItem::NoMerges => {
                        effects.extend(self.dispatch(Action::ToggleNoMergesFilter));
                    }
                    FilterBarItem::Chip(field) => {
                        let act = self.open_filter_editor_action(field);
                        effects.extend(self.dispatch(act));
                    }
                    FilterBarItem::RangeClear => {
                        self.log.filter.set_bar_focus(None);
                        effects.extend(self.dispatch(Action::ClearRangeFilter));
                    }
                    FilterBarItem::ClearAll => {
                        self.log.filter.set_bar_focus(None);
                        effects.extend(self.dispatch(Action::ClearAllFilters));
                    }
                    FilterBarItem::Presentation => {
                        let act = self.open_presentation_menu_action();
                        effects.extend(self.dispatch(act));
                    }
                }
            }
            Action::FilterBarClearFocused => {
                let Some(item) = self.log.filter.bar_focus else {
                    return effects;
                };
                match item {
                    FilterBarItem::Chip(field) => {
                        effects.extend(self.dispatch(Action::ClearFilterField(field)));
                    }
                    FilterBarItem::RangeClear => {
                        self.log.filter.set_bar_focus(None);
                        effects.extend(self.dispatch(Action::ClearRangeFilter));
                    }
                    FilterBarItem::ClearAll => {
                        self.log.filter.set_bar_focus(None);
                        effects.extend(self.dispatch(Action::ClearAllFilters));
                    }
                    _ => {}
                }
            }
            Action::FlushPendingDetails => {
                let now = self.now();
                self.flush_pending_at(now, &mut effects);
            }
            Action::RunCliProbe(args) => {
                effects.push(Effect::RunCli {
                    args,
                    stdin_payload: None,
                    env: Vec::new(),
                    is_read_only: true,
                    refresh_after: RefreshScope::None,
                });
            }
            Action::Resize | Action::TickSpinner => {
                if matches!(action, Action::Resize)
                    && matches!(self.drag_state, Some(super::DragState::Scrollbar(_)))
                {
                    self.drag_state = None;
                }
                if matches!(action, Action::TickSpinner) {
                    self.spinner_frame = self.spinner_frame.wrapping_add(1);
                    if !self.credentials.is_empty() {
                        self.sync_credential_dialog();
                    }
                }
            }
            Action::CopyText(text) => {
                self.status_notice = Some(self.i18n.t_fmt("toast.copied_text", &[("text", &text)]));
                effects.push(Effect::CopyToClipboard(text));
            }
            Action::FilterLogByPath(path) => {
                self.set_focus(WorkspaceTab::Log, PaneId::LogCommitTable);
                let now = self.now();
                let restore_filter_key = self.log_restore_filter_key();
                let mut lctx = LogDispatchCtx {
                    snap: snap.as_ref(),
                    branch_colors: &self.branch_colors,
                    diff_caches: &self.diff_caches,
                    i18n: &self.i18n,
                    restore_filter_key: &restore_filter_key,
                    now,
                    width,
                    async_graph_enabled: self.async_graph_enabled,
                    focused_pane: &mut self.focused_pane,
                    status_notice: &mut self.status_notice,
                    effects: &mut effects,
                };
                let _ = self.log.dispatch(&Action::FilterLogByPath(path), &mut lctx);
            }
            Action::ShowDirectoryHistory(path) => {
                self.set_focus(WorkspaceTab::Log, PaneId::LogCommitTable);
                let now = self.now();
                let restore_filter_key = self.log_restore_filter_key();
                let mut lctx = LogDispatchCtx {
                    snap: snap.as_ref(),
                    branch_colors: &self.branch_colors,
                    diff_caches: &self.diff_caches,
                    i18n: &self.i18n,
                    restore_filter_key: &restore_filter_key,
                    now,
                    width,
                    async_graph_enabled: self.async_graph_enabled,
                    focused_pane: &mut self.focused_pane,
                    status_notice: &mut self.status_notice,
                    effects: &mut effects,
                };
                let _ = self
                    .log
                    .dispatch(&Action::ShowDirectoryHistory(path), &mut lctx);
            }
            Action::RestorePreDirHistoryFilter => {
                let now = self.now();
                let restore_filter_key = self.log_restore_filter_key();
                let mut lctx = LogDispatchCtx {
                    snap: snap.as_ref(),
                    branch_colors: &self.branch_colors,
                    diff_caches: &self.diff_caches,
                    i18n: &self.i18n,
                    restore_filter_key: &restore_filter_key,
                    now,
                    width,
                    async_graph_enabled: self.async_graph_enabled,
                    focused_pane: &mut self.focused_pane,
                    status_notice: &mut self.status_notice,
                    effects: &mut effects,
                };
                let _ = self
                    .log
                    .dispatch(&Action::RestorePreDirHistoryFilter, &mut lctx);
            }
            other => {
                let now = self.now();
                let handled = self.console.dispatch(&other)
                    || self
                        .stash
                        .dispatch(&other, &self.diff_caches, snap.as_deref())
                    || {
                        let restore_filter_key = self.log_restore_filter_key();
                        let mut lctx = LogDispatchCtx {
                            snap: snap.as_ref(),
                            branch_colors: &self.branch_colors,
                            diff_caches: &self.diff_caches,
                            i18n: &self.i18n,
                            restore_filter_key: &restore_filter_key,
                            now,
                            width,
                            async_graph_enabled: self.async_graph_enabled,
                            focused_pane: &mut self.focused_pane,
                            status_notice: &mut self.status_notice,
                            effects: &mut effects,
                        };
                        self.log.dispatch(&other, &mut lctx)
                    }
                    || self.dispatch_file_history_action(&other, &mut effects)
                    || self.dispatch_reflog_action(&other, &mut effects)
                    || self.dispatch_annotate_action(&other, &mut effects)
                    || self.dispatch_push_action(&other, &mut effects)
                    || self.dispatch_git_action(&other, &mut effects)
                    || self.dispatch_repo_action(&other, &mut effects)
                    || self.dispatch_browse_action(&other, &mut effects);
                if !handled {
                    let default_remote = self.default_remote();
                    let mut modals = Vec::new();
                    let undo_rollback_key = matches!(
                        &other,
                        Action::StageDiffRollbackSelection
                            | Action::ApplyStageDiffHunk(
                                _,
                                crate::hit_test::DiffHunkActionKind::Rollback
                            )
                    )
                    .then(|| {
                        crate::keymap::resolve::resolve_shadowed_action_shortcut(
                            self,
                            &[
                                crate::config::KeymapScope::Diff,
                                crate::config::KeymapScope::Commit,
                                crate::config::KeymapScope::Global,
                            ],
                            &crate::keymap::KeyAction::UndoRollback,
                        )
                    })
                    .flatten();
                    let mut cctx = crate::stage_view::CommitContext {
                        snap: snap.as_deref(),
                        default_remote: &default_remote,
                        warn_crlf: self.config.jbgit.commit.warn_crlf,
                        i18n: &self.i18n,
                        undo_rollback_key,
                        now,
                        focused_pane: &mut self.focused_pane,
                        loading_snapshot: &mut self.loading_snapshot,
                        status_notice: &mut self.status_notice,
                        effects: &mut effects,
                        modals: &mut modals,
                    };
                    let _ = self.stage_workbench.dispatch(&other, &mut cctx);
                    for m in modals {
                        self.push_modal(m);
                    }
                }
            }
        }

        if close_focused_preview {
            let pane = self.log_body.map_or(PaneId::LogChangesTree, |body| {
                crate::views::log::log_focus_fallback(self, PaneId::LogDetailsDiff, body)
            });
            self.set_focus(WorkspaceTab::Log, pane);
        }
        self.reconcile_all_requests(&mut effects);
        effects
    }

    pub(crate) fn reconcile_all_requests(&mut self, effects: &mut Vec<Effect>) {
        let now = self.now();
        self.reconcile_log_requests(now, effects);
        self.reconcile_file_history_requests(now, effects);
        self.reconcile_reflog_requests(now, effects);
        self.reconcile_annotate_requests(now, effects);
        self.reconcile_push_dialog_requests(now, effects);
        self.stage_workbench.reconcile_requests(
            self.active_tab == WorkspaceTab::Commit,
            now,
            &mut self.stage_syntax,
            self.config.jbgit.diff.syntax_highlight,
            effects,
        );
        self.stash.reconcile_requests(
            self.repo_snapshot.as_ref(),
            &self.diff_caches,
            self.active_tab == WorkspaceTab::Stash,
            effects,
        );
        self.reconcile_stash_syntax(effects);
    }

    pub fn reconcile_log_requests(&mut self, now: Instant, effects: &mut Vec<Effect>) {
        let mut rctx = LogReconcileCtx {
            snap: self.repo_snapshot.as_ref(),
            branch_colors: &self.branch_colors,
            diff_caches: &mut self.diff_caches,
            file_syntax: &mut self.file_syntax,
            syntax_enabled: self.config.jbgit.diff.syntax_highlight,
            i18n: &self.i18n,
            async_graph_enabled: self.async_graph_enabled,
            status_notice: &mut self.status_notice,
            effects,
        };
        self.log.reconcile_requests(now, &mut rctx);
    }
}

/// Filters a paste for a single-line diff-search box and splits off its last
/// char. Callers append the prefix to the query silently and dispatch only the
/// last char as a `DiffSearchChar`, so a paste recomputes the search once
/// instead of once per pasted char.
fn split_diff_search_paste(text: &str) -> Option<(String, char)> {
    let mut clean: String = text
        .chars()
        .filter(|c| *c != '\n' && *c != '\r' && !c.is_control())
        .collect();
    let last = clean.pop()?;
    Some((clean, last))
}
