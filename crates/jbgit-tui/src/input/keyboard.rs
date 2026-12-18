use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jbgit_core::PaneId;

use crate::app::{Action, AppState, DiffScope, ModalLayer, PopupKind};
use crate::config::KeymapScope;
use crate::hit_test::HitTarget;
use crate::input_stage::route_commit_priority_key;
use crate::keymap::KeyAction;
use crate::log_view::{
    apply_filter_suggestion, complete_last_token_for_field, filter_suggestions_with_context,
};

use super::menus::{route_conflict_merge_key, route_conflict_queue_key, route_context_menu_key};

pub(crate) const SPLITTER_H_STEP: isize = 3;
pub(crate) const SPLITTER_V_STEP: isize = 2;

pub(crate) fn splitter_action_from_key(
    key: &KeyEvent,
    km: &crate::config::KeymapConfig,
) -> Option<Action> {
    splitter_action_in_scopes(key, km, &[KeymapScope::Global])
}

/// Resolves `key` across `scopes` (highest priority first) and maps it to a
/// splitter action only when the winning binding is a resize/reset action, so a
/// modal scope's own binding (or `noop`) for the same key shadows `[global]`.
pub(crate) fn splitter_action_in_scopes(
    key: &KeyEvent,
    km: &crate::config::KeymapConfig,
    scopes: &[KeymapScope],
) -> Option<Action> {
    let matched = km.match_key_in_scopes(scopes, key, |_| true)?;
    Some(match matched {
        KeyAction::ResizePaneLeft => Action::AdjustSplitter {
            axis: jbgit_core::SplitAxis::Horizontal,
            delta: -SPLITTER_H_STEP,
        },
        KeyAction::ResizePaneRight => Action::AdjustSplitter {
            axis: jbgit_core::SplitAxis::Horizontal,
            delta: SPLITTER_H_STEP,
        },
        KeyAction::ResizePaneUp => Action::AdjustSplitter {
            axis: jbgit_core::SplitAxis::Vertical,
            delta: -SPLITTER_V_STEP,
        },
        KeyAction::ResizePaneDown => Action::AdjustSplitter {
            axis: jbgit_core::SplitAxis::Vertical,
            delta: SPLITTER_V_STEP,
        },
        KeyAction::ResetPaneLayout => Action::ResetViewSplitters,
        _ => return None,
    })
}

pub(crate) fn plain_char(key: &KeyEvent) -> Option<char> {
    match key.code {
        KeyCode::Char(c)
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT) =>
        {
            Some(c)
        }
        _ => None,
    }
}

/// Active workspace Diff input, shared by routing and contextual hints.
pub(crate) fn workspace_diff_search_input(state: &AppState) -> Option<DiffScope> {
    use jbgit_core::WorkspaceTab;
    match state.active_tab {
        WorkspaceTab::Log
            if state.log.details.diff.search.editing
                && (state.log.details.diff.zoomed
                    || (state.focused_pane == PaneId::LogDetailsDiff
                        && state.log_diff_is_visible())) =>
        {
            Some(DiffScope::Log)
        }
        WorkspaceTab::Commit
            if state.focused_pane == PaneId::CommitDiffPreview
                && state.stage_workbench.diff_search().editing =>
        {
            Some(DiffScope::Stage)
        }
        WorkspaceTab::Stash
            if state.focused_pane == PaneId::StashDiffPreview
                && state.stash.diff().search.editing =>
        {
            Some(DiffScope::Stash)
        }
        _ => None,
    }
}

pub(crate) fn log_speed_search_input_active(state: &AppState) -> bool {
    state.active_tab == jbgit_core::WorkspaceTab::Log
        && state.log.speed_search.active
        && state.log.speed_search.editing
}

pub(crate) fn route_diff_search_editing_key(
    key: &KeyEvent,
    scope: DiffScope,
    km: &crate::config::KeymapConfig,
) -> Vec<Action> {
    let matched = km.match_key_in_scopes(&[KeymapScope::TextInput], key, |a| {
        matches!(
            a,
            KeyAction::TextCancel
                | KeyAction::TextConfirm
                | KeyAction::TextBackspace
                | KeyAction::TextClearLine
                | KeyAction::TextMoveDown
                | KeyAction::TextMoveUp
        )
    });
    match matched {
        Some(KeyAction::TextCancel) => vec![Action::DiffSearchClose(scope)],
        Some(KeyAction::TextConfirm) => vec![Action::DiffSearchConfirm(scope)],
        Some(KeyAction::TextBackspace) => vec![Action::DiffSearchBackspace(scope)],
        Some(KeyAction::TextClearLine) => vec![Action::DiffSearchClear(scope)],
        Some(KeyAction::TextMoveDown) => vec![Action::DiffSearchJump {
            scope,
            delta: 1,
            wrap: false,
        }],
        Some(KeyAction::TextMoveUp) => vec![Action::DiffSearchJump {
            scope,
            delta: -1,
            wrap: false,
        }],
        _ => match plain_char(key) {
            Some(c) if !c.is_control() => vec![Action::DiffSearchChar(scope, c)],
            _ => Vec::new(),
        },
    }
}

pub(super) fn route_global_priority_key(key: &KeyEvent, state: &AppState) -> Option<Action> {
    let km = &state.config.keymap;
    if km.matches_action_in_scopes(&[KeymapScope::Global], key, &KeyAction::ForceQuit) {
        return Some(Action::Quit);
    }
    if state.modal_stack.is_empty() && state.notification.is_some() {
        let matched = km.match_key_in_scopes(&[KeymapScope::Notification], key, |a| {
            matches!(
                a,
                KeyAction::NotificationActivate | KeyAction::NotificationDismiss
            )
        });
        match matched {
            Some(KeyAction::NotificationActivate)
                if state
                    .notification
                    .as_ref()
                    .is_some_and(|n| n.action.is_some()) =>
            {
                return Some(Action::NotificationActivate);
            }
            Some(KeyAction::NotificationDismiss) => {
                return Some(Action::NotificationDismiss);
            }
            _ => {}
        }
    }

    None
}

/// Used by the Log table's shortcut hints to check whether priority input
/// routing consumes a key before the normal keymap lookup gets to see it.
pub(crate) fn log_table_key_reaches_keymap(key: &KeyEvent, state: &AppState) -> bool {
    route_global_priority_key(key, state).is_none() && route_log_priority_key(key, state).is_none()
}

/// Does the normal workspace key matcher get this key? Keep footer candidates
/// from competing with editor/filter/search routing or global priority keys.
pub(crate) fn workspace_key_reaches_keymap(key: &KeyEvent, state: &AppState) -> bool {
    if !state.modal_stack.is_empty() || route_global_priority_key(key, state).is_some() {
        return false;
    }
    use jbgit_core::WorkspaceTab;
    match state.active_tab {
        WorkspaceTab::Log => route_log_priority_key(key, state).is_none(),
        WorkspaceTab::Commit => route_commit_priority_key(key, state).is_none(),
        WorkspaceTab::Stash => workspace_diff_search_input(state).is_none(),
        WorkspaceTab::Console => true,
    }
}

pub(crate) fn route_key(key: KeyEvent, state: &AppState) -> Vec<Action> {
    let km = &state.config.keymap;
    if let Some(action) = route_global_priority_key(&key, state) {
        return vec![action];
    }

    if !state.modal_stack.is_empty() {
        return route_modal_key(key, state);
    }

    if state.active_tab == jbgit_core::WorkspaceTab::Log
        && let Some(actions) = route_log_priority_key(&key, state)
    {
        return actions;
    }

    if state.active_tab == jbgit_core::WorkspaceTab::Commit
        && let Some(actions) = route_commit_priority_key(&key, state)
    {
        return actions;
    }

    if workspace_diff_search_input(state) == Some(DiffScope::Stash) {
        return route_diff_search_editing_key(&key, DiffScope::Stash, km);
    }

    let clear_bracket = state.active_tab == jbgit_core::WorkspaceTab::Commit
        && state.focused_pane == PaneId::CommitDiffPreview
        && state.stage_workbench.bracket_jump_at().is_some()
        && !km.matches_action_in_scopes(&[KeymapScope::Diff], &key, &KeyAction::NextHunk)
        && !km.matches_action_in_scopes(&[KeymapScope::Diff], &key, &KeyAction::PrevHunk);

    let mut prefix = Vec::new();
    if clear_bracket {
        prefix.push(Action::StageClearBracketJump);
    }

    if let Some(actions) = crate::keymap::route_dynamic_key(&key, state) {
        prefix.extend(actions);
        return prefix;
    }

    if !state.pending_keys.is_empty() {
        prefix.push(Action::ClearPendingKeySequence);
    }
    prefix
}

pub(super) fn popup_candidate_count(kind: PopupKind, query: &str, state: &AppState) -> usize {
    match kind {
        PopupKind::FilterEditor(field) => {
            let snap = state.repo_snapshot.as_deref();
            let has_fav = !state
                .log
                .favorite_branch_names(state.repo_snapshot.as_ref())
                .is_empty();
            let hist = state.log.filter.history_for(field);
            filter_suggestions_with_context(field, snap, query, has_fav, hist).len()
        }
        PopupKind::ChooseParent => state
            .log
            .graph
            .parent_candidates(state.repo_snapshot.as_ref())
            .len(),
        PopupKind::ChooseChild => state
            .log
            .graph
            .child_candidates(state.repo_snapshot.as_ref())
            .len(),
        PopupKind::CommitHistory => {
            let q_low = query.to_ascii_lowercase();
            state
                .stage_workbench
                .commit_history_candidates(state.repo_snapshot.as_deref())
                .iter()
                .filter(|m| q_low.is_empty() || m.to_ascii_lowercase().contains(&q_low))
                .count()
        }
        _ => 0,
    }
}

fn modal_navigation_key<'a>(
    key: &KeyEvent,
    state: &'a AppState,
    picker: bool,
    can_confirm: impl Fn() -> bool,
) -> Option<&'a KeyAction> {
    state
        .config
        .keymap
        .match_key_in_scopes(&[KeymapScope::Modal], key, |action| {
            matches!(
                action,
                KeyAction::Cancel
                    | KeyAction::ModalClose
                    | KeyAction::CursorDown
                    | KeyAction::CursorUp
            ) || (matches!(action, KeyAction::Confirm) && can_confirm())
                || (!picker
                    && matches!(
                        action,
                        KeyAction::PageDown
                            | KeyAction::PageUp
                            | KeyAction::GotoTop
                            | KeyAction::GotoBottom
                    ))
        })
}

pub(crate) fn commit_link_hint_key(
    state: &AppState,
    run: &KeyAction,
    picker: bool,
) -> Option<String> {
    crate::keymap::resolve::routed_hint_key(
        &state.config.keymap,
        &[KeymapScope::Modal],
        std::slice::from_ref(run),
        |key| {
            route_global_priority_key(&key, state).is_none()
                && modal_navigation_key(&key, state, picker, || true) == Some(run)
        },
    )
}

fn route_modal_key(key: KeyEvent, state: &AppState) -> Vec<Action> {
    let Some(top) = state.modal_stack.last() else {
        return Vec::new();
    };
    match top {
        ModalLayer::ContextMenu { .. } => route_context_menu_key(key, state),
        ModalLayer::Dialog(_) => vec![Action::DialogKey(key)],
        ModalLayer::FileHistory(_) => route_file_history_key(&key, state),
        ModalLayer::Reflog(_) => route_reflog_key(&key, state),
        ModalLayer::CommitLinks { selected, .. } => {
            match modal_navigation_key(&key, state, true, || true) {
                Some(KeyAction::Cancel | KeyAction::ModalClose) => vec![Action::PopModal],
                Some(KeyAction::CursorDown) => vec![Action::MoveCommitLink(1)],
                Some(KeyAction::CursorUp) => vec![Action::MoveCommitLink(-1)],
                Some(KeyAction::Confirm) => vec![Action::FollowCommitLink(*selected)],
                _ => Vec::new(),
            }
        }
        ModalLayer::CommitMessage { message, .. } => {
            match modal_navigation_key(&key, state, false, || {
                state
                    .log
                    .commit_links
                    .expanded(state.repo_snapshot.as_ref(), message)
                    .has_targets()
            }) {
                Some(KeyAction::Confirm) => vec![Action::OpenCommitLinks],
                Some(KeyAction::Cancel | KeyAction::ModalClose) => vec![Action::PopModal],
                Some(KeyAction::CursorDown) => vec![Action::ScrollCommitMessageModal(1)],
                Some(KeyAction::CursorUp) => vec![Action::ScrollCommitMessageModal(-1)],
                Some(KeyAction::PageDown) => vec![Action::ScrollCommitMessageModal(10)],
                Some(KeyAction::PageUp) => vec![Action::ScrollCommitMessageModal(-10)],
                Some(KeyAction::GotoTop) => {
                    vec![Action::ScrollCommitMessageModal(
                        crate::app::SCROLL_GOTO_TOP,
                    )]
                }
                Some(KeyAction::GotoBottom) => vec![Action::ScrollCommitMessageModal(
                    crate::app::SCROLL_GOTO_BOTTOM,
                )],
                _ => Vec::new(),
            }
        }
        ModalLayer::Annotate(_) => route_annotate_key(&key, state),
        ModalLayer::PushDialog(_) => route_push_dialog_key(&key, state),
        ModalLayer::Remotes(_) => crate::remotes_view::route_remotes_key(&key, state),
        ModalLayer::BranchCleanup(_) => {
            crate::branch_cleanup::route_branch_cleanup_key(&key, state)
        }
        ModalLayer::RepoSwitcher(_) => crate::repo_switcher::route_repo_switcher_key(&key, state),
        ModalLayer::Welcome(_) => crate::repo_lifecycle::route_welcome_key(&key, state),
        ModalLayer::CloneRepo(_) => crate::repo_lifecycle::route_clone_repo_key(&key, state),
        ModalLayer::Worktrees(_) => crate::worktrees_view::route_worktrees_key(&key, state),
        ModalLayer::ApplyPatch(_) => crate::patch_view::route_apply_patch_key(&key, state),
        ModalLayer::TreeBrowser(_) => crate::tree_browser::route_tree_browser_key(&key, state),
        ModalLayer::ConflictResolver(_) => route_conflict_merge_key(&key, state),
        ModalLayer::ConflictQueue(_) => route_conflict_queue_key(&key, state),
        ModalLayer::ThreeWayInspector { scroll, .. } | ModalLayer::HookError { scroll, .. } => {
            let page = scroll.page_step(10) as usize;
            let offset = scroll.offset();
            let next = match modal_navigation_key(&key, state, false, || true) {
                Some(KeyAction::Cancel | KeyAction::Confirm | KeyAction::ModalClose) => {
                    return vec![Action::PopModal];
                }
                Some(KeyAction::CursorDown) => offset.saturating_add(1),
                Some(KeyAction::CursorUp) => offset.saturating_sub(1),
                Some(KeyAction::PageDown) => offset.saturating_add(page),
                Some(KeyAction::PageUp) => offset.saturating_sub(page),
                Some(KeyAction::GotoTop) => 0,
                Some(KeyAction::GotoBottom) => scroll.max_scroll().unwrap_or(0),
                _ => return Vec::new(),
            };
            vec![Action::ScrollPaneTo(
                crate::app::ScrollPane::ReadOnlyModal,
                next,
            )]
        }
        ModalLayer::BranchesPopup { .. } => {
            crate::branches_popup::route_branches_popup_key(&key, state)
        }
        ModalLayer::ShortcutsHelp { .. } => route_shortcuts_help_key(&key, state),
        ModalLayer::PalettePreview => {
            let matched = state.config.keymap.match_key_in_scopes(
                &[KeymapScope::Menu, KeymapScope::Modal],
                &key,
                |a| matches!(a, KeyAction::Cancel | KeyAction::ToggleGlyphMode),
            );
            match matched {
                Some(KeyAction::Cancel) => vec![Action::PopModal],
                Some(KeyAction::ToggleGlyphMode) => vec![Action::ToggleGlyphMode],
                _ => Vec::new(),
            }
        }
        ModalLayer::FilterEditor { .. }
        | ModalLayer::GoToRevision { .. }
        | ModalLayer::ChooseParent { .. }
        | ModalLayer::ChooseChild { .. }
        | ModalLayer::CommitHistory { .. } => {
            let kind = top.popup_kind().expect("popup kind");
            let (query_ref, selected_val) = top.popup_query_and_selected().unwrap_or(("", 0));
            let selection_touched = top.filter_editor_selection_touched();
            let query = query_ref.to_string();
            let selected = selected_val;
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            let alt = key.modifiers.contains(KeyModifiers::ALT);
            let is_plain_char = !ctrl && !alt && matches!(key.code, KeyCode::Char(_));
            let matched = state.config.keymap.match_key_in_scopes(
                &[KeymapScope::TextInput, KeymapScope::Modal],
                &key,
                |a| match a {
                    KeyAction::TextClearLine => {
                        !is_plain_char
                            && !matches!(kind, PopupKind::ChooseParent | PopupKind::ChooseChild)
                    }
                    KeyAction::ModalActionAlt => !is_plain_char && kind == PopupKind::GoToRevision,
                    KeyAction::Cancel
                    | KeyAction::TextCancel
                    | KeyAction::Confirm
                    | KeyAction::TextConfirm
                    | KeyAction::TextComplete
                    | KeyAction::FocusNext
                    | KeyAction::TextBackspace
                    | KeyAction::TextMoveUp
                    | KeyAction::CursorUp
                    | KeyAction::TextMoveDown
                    | KeyAction::CursorDown => !is_plain_char,
                    _ => false,
                },
            );
            match matched {
                Some(KeyAction::Cancel | KeyAction::TextCancel) => vec![Action::PopModal],
                Some(KeyAction::ModalActionAlt) => {
                    vec![Action::PopModal, Action::BrowseRevisionExpr(query)]
                }
                Some(KeyAction::Confirm | KeyAction::TextConfirm) => match kind {
                    PopupKind::FilterEditor(field) => {
                        let expr = if selection_touched {
                            let snap = state.repo_snapshot.as_deref();
                            let has_fav = !state
                                .log
                                .favorite_branch_names(state.repo_snapshot.as_ref())
                                .is_empty();
                            let hist = state.log.filter.history_for(field);
                            let suggestions =
                                filter_suggestions_with_context(field, snap, &query, has_fav, hist);
                            if let Some(s) =
                                suggestions.get(selected.min(suggestions.len().saturating_sub(1)))
                            {
                                apply_filter_suggestion(field, &query, s)
                            } else {
                                query
                            }
                        } else {
                            query
                        };
                        vec![Action::PopModal, Action::ApplyFilterField { field, expr }]
                    }
                    PopupKind::GoToRevision => {
                        vec![Action::PopModal, Action::GoToRevision(query)]
                    }
                    PopupKind::ChooseParent => {
                        let count = popup_candidate_count(kind, &query, state);
                        if count == 0 {
                            vec![Action::PopModal]
                        } else {
                            vec![
                                Action::PopModal,
                                Action::GoToParent(selected.min(count - 1)),
                            ]
                        }
                    }
                    PopupKind::ChooseChild => {
                        let count = popup_candidate_count(kind, &query, state);
                        if count == 0 {
                            vec![Action::PopModal]
                        } else {
                            vec![
                                Action::PopModal,
                                Action::GoToChildCandidate(selected.min(count - 1)),
                            ]
                        }
                    }
                    PopupKind::CommitHistory => {
                        let q_low = query.to_ascii_lowercase();
                        let candidates = state
                            .stage_workbench
                            .commit_history_candidates(state.repo_snapshot.as_deref());
                        let matching: Vec<usize> = candidates
                            .iter()
                            .enumerate()
                            .filter(|(_, m)| {
                                q_low.is_empty() || m.to_ascii_lowercase().contains(&q_low)
                            })
                            .map(|(i, _)| i)
                            .collect();
                        if let Some(&idx) =
                            matching.get(selected.min(matching.len().saturating_sub(1)))
                        {
                            vec![Action::PopModal, Action::CommitApplyHistory(idx)]
                        } else {
                            vec![Action::PopModal]
                        }
                    }
                    _ => Vec::new(),
                },
                Some(KeyAction::TextComplete | KeyAction::FocusNext) => {
                    if let PopupKind::FilterEditor(field) = kind {
                        let snap = state.repo_snapshot.as_deref();
                        let has_fav = !state
                            .log
                            .favorite_branch_names(state.repo_snapshot.as_ref())
                            .is_empty();
                        let hist = state.log.filter.history_for(field);
                        let suggestions =
                            filter_suggestions_with_context(field, snap, &query, has_fav, hist);
                        if let Some(s) =
                            suggestions.get(selected.min(suggestions.len().saturating_sub(1)))
                        {
                            return vec![Action::PopupSetState {
                                query: complete_last_token_for_field(field, &query, s),
                                selected: 0,
                            }];
                        }
                    }
                    Vec::new()
                }
                Some(KeyAction::TextBackspace) => {
                    let mut next_q = query;
                    next_q.pop();
                    vec![Action::PopupSetState {
                        query: next_q,
                        selected: 0,
                    }]
                }
                Some(KeyAction::TextClearLine) => vec![Action::PopupSetState {
                    query: String::new(),
                    selected: 0,
                }],
                Some(KeyAction::TextMoveUp | KeyAction::CursorUp) => {
                    let max_idx = popup_candidate_count(kind, &query, state).saturating_sub(1);
                    vec![Action::PopupSelectCandidate(
                        selected.min(max_idx).saturating_sub(1),
                    )]
                }
                Some(KeyAction::TextMoveDown | KeyAction::CursorDown) => {
                    let max_idx = popup_candidate_count(kind, &query, state).saturating_sub(1);
                    vec![Action::PopupSelectCandidate(
                        selected.saturating_add(1).min(max_idx),
                    )]
                }
                _ => match key.code {
                    KeyCode::Char(d @ '1'..='9')
                        if (kind == PopupKind::ChooseParent || kind == PopupKind::ChooseChild)
                            && !ctrl
                            && !alt =>
                    {
                        let idx = (d as usize) - ('1' as usize);
                        if kind == PopupKind::ChooseParent {
                            let pcount = state
                                .log
                                .graph
                                .parent_candidates(state.repo_snapshot.as_ref())
                                .len();
                            if idx < pcount {
                                vec![Action::PopModal, Action::GoToParent(idx)]
                            } else {
                                Vec::new()
                            }
                        } else {
                            let ccount = state
                                .log
                                .graph
                                .child_candidates(state.repo_snapshot.as_ref())
                                .len();
                            if idx < ccount {
                                vec![Action::PopModal, Action::GoToChildCandidate(idx)]
                            } else {
                                Vec::new()
                            }
                        }
                    }
                    KeyCode::Char(ch) if !ctrl && !alt => {
                        let mut next_q = query;
                        next_q.push(ch);
                        vec![Action::PopupSetState {
                            query: next_q,
                            selected: 0,
                        }]
                    }
                    _ => Vec::new(),
                },
            }
        }
    }
}

fn route_shortcuts_help_key(key: &KeyEvent, state: &AppState) -> Vec<Action> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let (query, selected) = match state.modal_stack.last() {
        Some(ModalLayer::ShortcutsHelp { query, selected }) => (query.clone(), *selected),
        _ => return Vec::new(),
    };

    if query.is_empty()
        && matches!(
            crate::keymap::check_scopes(&[*key], state),
            crate::keymap::MatchResult::Exact(b) if b.run == KeyAction::Help
        )
    {
        return vec![Action::PopModal];
    }

    let matched = crate::keymap::help::shortcuts_help_action(&state.config.keymap, key);

    match matched {
        Some(KeyAction::Cancel | KeyAction::TextCancel | KeyAction::Help) => vec![Action::PopModal],
        Some(
            KeyAction::CursorUp
            | KeyAction::TextMoveUp
            | KeyAction::CursorDown
            | KeyAction::TextMoveDown
            | KeyAction::PageUp
            | KeyAction::PageDown,
        ) => {
            let rows = crate::keymap::build_help_rows(state, &query);
            let delta = match matched {
                Some(KeyAction::CursorUp | KeyAction::TextMoveUp) => -1,
                Some(KeyAction::CursorDown | KeyAction::TextMoveDown) => 1,
                Some(KeyAction::PageUp) => -8,
                _ => 8,
            };
            let next = crate::keymap::step_help_selection(&rows, selected, delta);
            vec![Action::PopupSetState {
                query,
                selected: next,
            }]
        }
        Some(KeyAction::Confirm | KeyAction::TextConfirm) => {
            let rows = crate::keymap::build_help_rows(state, &query);
            let resolved = crate::keymap::resolve_help_selection(&rows, selected);
            // A miss or an informational hint isn't a command. Preserve the search.
            let Some(crate::keymap::HelpRow::Entry { run: Some(r), .. }) = rows.get(resolved)
            else {
                return Vec::new();
            };
            let mut out = vec![Action::PopModal];
            if *r != KeyAction::Help {
                if !crate::keymap::is_action_applicable(r, state) {
                    let desc = crate::keymap::localized_action_desc(state, r, None);
                    let pane = state.i18n.pane_title(state.focused_pane);
                    out.push(Action::Notice(state.i18n.t_fmt(
                        "help.action_not_applicable",
                        &[("action", &desc), ("pane", pane)],
                    )));
                } else if let Some(actions) = crate::keymap::execute_action(r, state) {
                    out.extend(actions);
                }
            }
            out
        }
        Some(KeyAction::TextClearLine) => {
            let rows = crate::keymap::build_help_rows(state, "");
            let first = crate::keymap::first_help_entry(&rows);
            vec![Action::PopupSetState {
                query: String::new(),
                selected: first,
            }]
        }
        Some(KeyAction::TextBackspace) => {
            let mut q = query;
            q.pop();
            let rows = crate::keymap::build_help_rows(state, &q);
            let first = crate::keymap::first_help_entry(&rows);
            vec![Action::PopupSetState {
                query: q,
                selected: first,
            }]
        }
        _ => match key.code {
            KeyCode::Char(ch) if !ctrl && !alt => {
                let mut q = query;
                q.push(ch);
                let rows = crate::keymap::build_help_rows(state, &q);
                let first = crate::keymap::first_help_entry(&rows);
                vec![Action::PopupSetState {
                    query: q,
                    selected: first,
                }]
            }
            _ => Vec::new(),
        },
    }
}

/// Log-tab keys that must win over global shortcuts: zoomed diff, filter text
/// typing and Branches search mode.
fn route_log_priority_key(key: &KeyEvent, state: &AppState) -> Option<Vec<Action>> {
    let km = &state.config.keymap;

    if workspace_diff_search_input(state) == Some(DiffScope::Log) {
        return Some(route_diff_search_editing_key(key, DiffScope::Log, km));
    }

    if state.log.details.diff.zoomed {
        if let Some(actions) = crate::keymap::route_dynamic_key(key, state) {
            return Some(actions);
        }
        let mut out = Vec::new();
        if !state.pending_keys.is_empty() {
            out.push(Action::ClearPendingKeySequence);
        }
        return Some(out);
    }

    if state.log.filter.editing_text {
        let matched = km.match_key_in_scopes(
            &[KeymapScope::FilterBar, KeymapScope::TextInput],
            key,
            |a| {
                matches!(
                    a,
                    KeyAction::TextCancel
                        | KeyAction::TextConfirm
                        | KeyAction::TextMoveDown
                        | KeyAction::TextComplete
                        | KeyAction::TextToggleMask
                        | KeyAction::TextBackspace
                        | KeyAction::FilterToggleRegex
                        | KeyAction::FilterToggleCase
                        | KeyAction::TextClearLine
                )
            },
        );
        return Some(match matched {
            Some(KeyAction::TextCancel | KeyAction::TextConfirm | KeyAction::TextMoveDown) => {
                vec![Action::FilterTextDone]
            }
            Some(KeyAction::TextComplete) => vec![Action::FilterBarStep(1)],
            Some(KeyAction::TextToggleMask) => vec![Action::FilterBarStep(-1)],
            Some(KeyAction::TextBackspace) => vec![Action::FilterTextBackspace],
            Some(KeyAction::FilterToggleRegex) => vec![Action::ToggleFilterRegex],
            Some(KeyAction::FilterToggleCase) => vec![Action::ToggleFilterCase],
            Some(KeyAction::TextClearLine) => vec![Action::FilterTextClear],
            _ => match plain_char(key) {
                Some(c) if !c.is_control() => vec![Action::FilterTextInput(c)],
                _ => Vec::new(),
            },
        });
    }

    if state.log.filter.bar_focus.is_some() && splitter_action_from_key(key, km).is_none() {
        let matched = km.match_key_in_scopes(&[KeymapScope::FilterBar], key, |a| {
            matches!(
                a,
                KeyAction::FilterBarBlur
                    | KeyAction::FocusNext
                    | KeyAction::FocusPrev
                    | KeyAction::Confirm
                    | KeyAction::FilterBarClear
                    | KeyAction::FocusFilter
            )
        });
        return Some(match matched {
            Some(KeyAction::FilterBarBlur) => vec![Action::FilterBarBlur],
            Some(KeyAction::FocusNext) => vec![Action::FilterBarStep(1)],
            Some(KeyAction::FocusPrev) => vec![Action::FilterBarStep(-1)],
            Some(KeyAction::Confirm) => vec![Action::FilterBarActivate],
            Some(KeyAction::FilterBarClear) => vec![Action::FilterBarClearFocused],
            Some(KeyAction::FocusFilter) => vec![Action::FocusFilterText],
            _ => Vec::new(),
        });
    }

    if state.log.speed_search.active {
        if log_speed_search_input_active(state) {
            let matched = km.match_key_in_scopes(&[KeymapScope::TextInput], key, |a| {
                matches!(
                    a,
                    KeyAction::TextCancel
                        | KeyAction::TextConfirm
                        | KeyAction::TextMoveDown
                        | KeyAction::TextMoveUp
                        | KeyAction::TextBackspace
                )
            });
            return Some(match matched {
                Some(KeyAction::TextCancel) => vec![Action::LogSpeedSearchClose],
                Some(KeyAction::TextConfirm) => vec![Action::LogSpeedSearchConfirm],
                Some(KeyAction::TextMoveDown) => vec![Action::LogSpeedSearchStep {
                    forward: true,
                    wrap: false,
                }],
                Some(KeyAction::TextMoveUp) => vec![Action::LogSpeedSearchStep {
                    forward: false,
                    wrap: false,
                }],
                Some(KeyAction::TextBackspace) => vec![Action::LogSpeedSearchBackspace],
                _ => match plain_char(key) {
                    Some(c) if !c.is_control() => vec![Action::LogSpeedSearchInput(c)],
                    _ => Vec::new(),
                },
            });
        } else if state.focused_pane == PaneId::LogCommitTable {
            let matched =
                km.match_key_in_scopes(&[KeymapScope::FilterBar, KeymapScope::Global], key, |a| {
                    matches!(
                        a,
                        KeyAction::SpeedSearchNext | KeyAction::SpeedSearchPrev | KeyAction::Cancel
                    )
                });
            match matched {
                Some(KeyAction::SpeedSearchNext) => {
                    return Some(vec![Action::LogSpeedSearchStep {
                        forward: true,
                        wrap: true,
                    }]);
                }
                Some(KeyAction::SpeedSearchPrev) => {
                    return Some(vec![Action::LogSpeedSearchStep {
                        forward: false,
                        wrap: true,
                    }]);
                }
                Some(KeyAction::Cancel) => return Some(vec![Action::LogSpeedSearchClose]),
                _ => {}
            }
        }
    }

    if state.focused_pane == PaneId::LogBranchesTree {
        let active_search = state.log.branches.searching;
        let speed_active =
            state.config.keymap.tree_speed_search && !state.log.branches.query.is_empty();
        if active_search {
            let matched = km.match_key_in_scopes(&[KeymapScope::TextInput], key, |a| {
                matches!(
                    a,
                    KeyAction::TextConfirm
                        | KeyAction::TextMoveUp
                        | KeyAction::TextMoveDown
                        | KeyAction::TextClearLine
                )
            });
            match matched {
                Some(KeyAction::TextConfirm) => return Some(vec![Action::BranchesSearchDone]),
                Some(KeyAction::TextMoveUp) => return Some(vec![Action::ScrollBranches(-1)]),
                Some(KeyAction::TextMoveDown) => return Some(vec![Action::ScrollBranches(1)]),
                Some(KeyAction::TextClearLine) => return Some(vec![Action::BranchesSearchClear]),
                _ => {}
            }
        }
        if active_search || speed_active {
            if let Some(matched) = km.match_key_in_scopes(&[KeymapScope::TextInput], key, |a| {
                matches!(a, KeyAction::TextCancel | KeyAction::TextBackspace)
            }) {
                return Some(match matched {
                    KeyAction::TextCancel => vec![Action::BranchesEscape],
                    KeyAction::TextBackspace => vec![Action::BranchesSearchBackspace],
                    _ => Vec::new(),
                });
            }
            if let Some(c) = plain_char(key)
                && !c.is_control()
                && c != ' '
            {
                return Some(vec![Action::BranchesSearchInput(c)]);
            }
        } else if state.config.keymap.tree_speed_search
            && let Some(c) = plain_char(key)
            && crate::keymap::actions::is_branch_speed_search_char(c)
        {
            return Some(vec![Action::BranchesSearchInput(c)]);
        }
    }
    None
}

fn route_file_history_key(key: &KeyEvent, state: &AppState) -> Vec<Action> {
    let Some(fh) = state.modal_stack.file_history() else {
        return vec![Action::FileHistoryEscape];
    };
    let km = &state.config.keymap;
    if fh.show_repo_version {
        let matched =
            km.match_key_in_scopes(&[KeymapScope::FileHistory, KeymapScope::Modal], key, |a| {
                matches!(
                    a,
                    KeyAction::Cancel
                        | KeyAction::FhViewRepoVersion
                        | KeyAction::CursorDown
                        | KeyAction::CursorUp
                        | KeyAction::PageDown
                        | KeyAction::PageUp
                        | KeyAction::GotoTop
                        | KeyAction::GotoBottom
                )
            });
        return match matched {
            Some(KeyAction::Cancel | KeyAction::FhViewRepoVersion) => {
                vec![Action::FileHistoryCloseRepoVersion]
            }
            Some(KeyAction::CursorDown) => vec![Action::FileHistoryBlobScroll(1)],
            Some(KeyAction::CursorUp) => vec![Action::FileHistoryBlobScroll(-1)],
            Some(KeyAction::PageDown) => vec![Action::FileHistoryBlobScroll(15)],
            Some(KeyAction::PageUp) => vec![Action::FileHistoryBlobScroll(-15)],
            Some(KeyAction::GotoTop) => {
                vec![Action::FileHistoryBlobScroll(crate::app::SCROLL_GOTO_TOP)]
            }
            Some(KeyAction::GotoBottom) => {
                vec![Action::FileHistoryBlobScroll(
                    crate::app::SCROLL_GOTO_BOTTOM,
                )]
            }
            _ => Vec::new(),
        };
    }
    if fh.diff.search.editing {
        return route_diff_search_editing_key(key, DiffScope::FileHistory, km);
    }
    if fh.search_editing {
        let matched = km.match_key_in_scopes(&[KeymapScope::TextInput], key, |a| {
            matches!(
                a,
                KeyAction::TextCancel
                    | KeyAction::TextConfirm
                    | KeyAction::TextBackspace
                    | KeyAction::TextClearLine
                    | KeyAction::TextMoveDown
                    | KeyAction::TextMoveUp
            )
        });
        return match matched {
            Some(KeyAction::TextCancel) => vec![Action::FileHistorySearchClose],
            Some(KeyAction::TextConfirm) => vec![Action::FileHistorySearchConfirm],
            Some(KeyAction::TextBackspace) => vec![Action::FileHistorySearchBackspace],
            Some(KeyAction::TextClearLine) => vec![Action::FileHistorySearchClear],
            Some(KeyAction::TextMoveDown) => vec![Action::FileHistoryMove {
                delta: 1,
                extend: false,
            }],
            Some(KeyAction::TextMoveUp) => vec![Action::FileHistoryMove {
                delta: -1,
                extend: false,
            }],
            _ => match plain_char(key) {
                Some(c) if !c.is_control() => vec![Action::FileHistorySearchChar(c)],
                _ => Vec::new(),
            },
        };
    }

    if let Some(action) =
        splitter_action_in_scopes(key, km, &[KeymapScope::FileHistory, KeymapScope::Global])
    {
        return vec![action];
    }

    let diff_zoomed = fh.diff.zoomed;
    let diff_focused = fh.focus == crate::log_view::FileHistoryFocus::Diff || diff_zoomed;
    let affected_focused = fh.focus == crate::log_view::FileHistoryFocus::AffectedFiles
        && fh.show_affected_files
        && !diff_zoomed;

    let allow_diff_override = |a: &KeyAction| match a {
        KeyAction::DiffSearch
        | KeyAction::DiffScrollLeft
        | KeyAction::DiffScrollRight
        | KeyAction::DiffScrollLeftFast
        | KeyAction::DiffScrollRightFast
        | KeyAction::PrevHunk
        | KeyAction::NextHunk => {
            diff_focused || matches!(a, KeyAction::PrevHunk | KeyAction::NextHunk)
        }
        KeyAction::DiffSearchNext | KeyAction::DiffSearchPrev => {
            diff_focused || fh.diff.search.active
        }
        _ => false,
    };

    let matched = if let Some(a) =
        km.match_key_in_scopes(&[KeymapScope::Diff], key, allow_diff_override)
    {
        Some(a)
    } else {
        km.match_key_in_scopes(
            &[
                KeymapScope::FileHistory,
                KeymapScope::Modal,
                KeymapScope::Global,
            ],
            key,
            |a| {
                if *a == KeyAction::ContextMenu {
                    return true;
                }
                match a {
                    KeyAction::FhCycleBranchScope | KeyAction::FhToggleFollow => {
                        !fh.is_selection_history()
                    }
                    KeyAction::FhToggleMarkAnchor => !diff_focused && !affected_focused,
                    KeyAction::DiffSearchNext | KeyAction::DiffSearchPrev => {
                        diff_focused || fh.diff.search.active
                    }
                    KeyAction::ExtendSelectionDown | KeyAction::ExtendSelectionUp => !diff_zoomed,
                    KeyAction::CursorDown
                    | KeyAction::CursorUp
                    | KeyAction::PageDown
                    | KeyAction::PageUp
                    | KeyAction::GotoTop
                    | KeyAction::GotoBottom => affected_focused || diff_focused || !diff_zoomed,
                    KeyAction::Cancel
                    | KeyAction::FocusNext
                    | KeyAction::FocusPrev
                    | KeyAction::Confirm
                    | KeyAction::FhLoadMore
                    | KeyAction::FhToggleDetails
                    | KeyAction::FhToggleAffected
                    | KeyAction::FhViewRepoVersion
                    | KeyAction::CopyHash
                    | KeyAction::CopyFilePatch
                    | KeyAction::FhGetVersion
                    | KeyAction::Annotate
                    | KeyAction::CompareFileWithLocal
                    | KeyAction::LogSpeedSearch
                    | KeyAction::ZoomDiff
                    | KeyAction::ToggleSideBySide
                    | KeyAction::CycleDiffContext
                    | KeyAction::ToggleDiffSoftWrap
                    | KeyAction::CycleDiffWhitespace
                    | KeyAction::DiffSearch
                    | KeyAction::PrevHunk
                    | KeyAction::NextHunk
                    | KeyAction::DiffScrollLeft
                    | KeyAction::DiffScrollRight
                    | KeyAction::DiffScrollLeftFast
                    | KeyAction::DiffScrollRightFast => true,
                    _ => false,
                }
            },
        )
    };

    let action = match matched {
        Some(KeyAction::Cancel) => Some(Action::FileHistoryEscape),
        Some(KeyAction::FocusNext | KeyAction::FocusPrev) => Some(Action::FileHistoryToggleFocus),
        Some(KeyAction::Confirm) if fh.is_on_load_more_row() => Some(Action::FileHistoryLoadMore),
        Some(KeyAction::Confirm) => Some(Action::FileHistoryJumpToLog),
        Some(KeyAction::ContextMenu) => {
            let idx = fh.selected;
            let anchor = state
                .hit_registry
                .find(|t| matches!(t, HitTarget::FileHistoryRow { idx: i } if *i == idx))
                .map(|r| {
                    let x = r.rect.x + (r.rect.width / 2).min(r.rect.width.saturating_sub(1));
                    (x, r.rect.y)
                })
                .unwrap_or_else(|| {
                    (
                        state.terminal_area.x + state.terminal_area.width / 4,
                        state.terminal_area.y + 5,
                    )
                });
            Some(Action::OpenContextMenuForTarget {
                target: HitTarget::FileHistoryRow { idx },
                anchor,
            })
        }
        Some(KeyAction::FhToggleMarkAnchor) => Some(Action::FileHistoryToggleMarkAnchor),
        Some(KeyAction::FhCycleBranchScope) => Some(Action::FileHistoryCycleBranchScope),
        Some(KeyAction::FhLoadMore) => Some(Action::FileHistoryLoadMore),
        Some(KeyAction::FhToggleDetails) => Some(Action::FileHistoryToggleCommitDetails),
        Some(KeyAction::FhToggleAffected) => Some(Action::FileHistoryToggleAffectedFiles),
        Some(KeyAction::FhViewRepoVersion) => Some(Action::FileHistoryOpenRepoVersion),
        Some(KeyAction::CopyHash) => Some(Action::FileHistoryCopyHash),
        Some(KeyAction::CopyFilePatch) => Some(Action::FileHistoryCopyPatch),
        Some(KeyAction::FhGetVersion) => Some(Action::FileHistoryGetVersion),
        Some(KeyAction::FhToggleFollow) => Some(Action::FileHistoryToggleFollow),
        Some(KeyAction::CycleDiffWhitespace) => {
            Some(Action::DiffCycleWhitespace(DiffScope::FileHistory))
        }
        Some(KeyAction::Annotate)
            if diff_focused
                && !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            Some(Action::DiffCycleWhitespace(DiffScope::FileHistory))
        }
        Some(KeyAction::Annotate) => Some(Action::FileHistoryAnnotate),
        Some(KeyAction::DiffScrollLeft) => Some(Action::DiffScrollHoriz(
            DiffScope::FileHistory,
            -crate::diff_session::DIFF_HORIZ_SCROLL_STEP,
        )),
        Some(KeyAction::DiffScrollRight) => Some(Action::DiffScrollHoriz(
            DiffScope::FileHistory,
            crate::diff_session::DIFF_HORIZ_SCROLL_STEP,
        )),
        Some(KeyAction::DiffScrollLeftFast) => {
            Some(Action::DiffScrollHoriz(DiffScope::FileHistory, -16))
        }
        Some(KeyAction::DiffScrollRightFast) => {
            Some(Action::DiffScrollHoriz(DiffScope::FileHistory, 16))
        }
        Some(KeyAction::CompareFileWithLocal) => Some(Action::FileHistoryToggleCompareLocal),
        Some(KeyAction::ToggleSideBySide) => {
            Some(Action::DiffToggleSideBySide(DiffScope::FileHistory))
        }
        Some(KeyAction::CycleDiffContext) => Some(Action::DiffCycleContext(DiffScope::FileHistory)),
        Some(KeyAction::ToggleDiffSoftWrap) => {
            Some(Action::DiffToggleSoftWrap(DiffScope::FileHistory))
        }
        Some(KeyAction::DiffSearch) => Some(Action::DiffSearchOpen(DiffScope::FileHistory)),
        Some(KeyAction::LogSpeedSearch) => Some(Action::FileHistorySearchOpen),
        Some(KeyAction::DiffSearchNext) => Some(Action::DiffSearchJump {
            scope: DiffScope::FileHistory,
            delta: 1,
            wrap: true,
        }),
        Some(KeyAction::DiffSearchPrev) => Some(Action::DiffSearchJump {
            scope: DiffScope::FileHistory,
            delta: -1,
            wrap: true,
        }),
        Some(KeyAction::PrevHunk) => Some(Action::DiffJumpHunk(DiffScope::FileHistory, -1)),
        Some(KeyAction::NextHunk) => Some(Action::DiffJumpHunk(DiffScope::FileHistory, 1)),
        Some(KeyAction::ZoomDiff) => Some(Action::FileHistoryToggleZoom),
        Some(KeyAction::ExtendSelectionUp) => Some(Action::FileHistoryMove {
            delta: -1,
            extend: true,
        }),
        Some(KeyAction::ExtendSelectionDown) => Some(Action::FileHistoryMove {
            delta: 1,
            extend: true,
        }),
        Some(KeyAction::CursorDown) => Some(if affected_focused {
            Action::FileHistoryAffectedMove(1)
        } else if diff_focused {
            Action::DiffScroll(DiffScope::FileHistory, 1)
        } else {
            Action::FileHistoryMove {
                delta: 1,
                extend: false,
            }
        }),
        Some(KeyAction::CursorUp) => Some(if affected_focused {
            Action::FileHistoryAffectedMove(-1)
        } else if diff_focused {
            Action::DiffScroll(DiffScope::FileHistory, -1)
        } else {
            Action::FileHistoryMove {
                delta: -1,
                extend: false,
            }
        }),
        Some(KeyAction::PageDown) => Some(if diff_focused {
            Action::DiffScroll(DiffScope::FileHistory, 10)
        } else {
            Action::FileHistoryMove {
                delta: 10,
                extend: false,
            }
        }),
        Some(KeyAction::PageUp) => Some(if diff_focused {
            Action::DiffScroll(DiffScope::FileHistory, -10)
        } else {
            Action::FileHistoryMove {
                delta: -10,
                extend: false,
            }
        }),
        Some(KeyAction::GotoTop) => Some(if diff_focused {
            Action::DiffScroll(DiffScope::FileHistory, crate::app::SCROLL_GOTO_TOP)
        } else {
            Action::FileHistorySelect {
                idx: 0,
                extend: false,
            }
        }),
        Some(KeyAction::GotoBottom) => Some(if diff_focused {
            Action::DiffScroll(DiffScope::FileHistory, crate::app::SCROLL_GOTO_BOTTOM)
        } else {
            Action::FileHistorySelect {
                idx: usize::MAX,
                extend: false,
            }
        }),
        _ => None,
    };
    action.into_iter().collect()
}

fn route_annotate_key(key: &KeyEvent, state: &AppState) -> Vec<Action> {
    let Some(ann) = state.modal_stack.annotate() else {
        return vec![Action::AnnotateEscape];
    };
    let km = &state.config.keymap;
    if ann.diff.search.editing {
        return route_diff_search_editing_key(key, DiffScope::Annotate, km);
    }
    if ann.goto_line_input.is_some() {
        let matched = km.match_key_in_scopes(&[KeymapScope::TextInput], key, |a| {
            matches!(
                a,
                KeyAction::TextCancel | KeyAction::TextConfirm | KeyAction::TextBackspace
            )
        });
        return match matched {
            Some(KeyAction::TextCancel) => vec![Action::AnnotateGotoLineCancel],
            Some(KeyAction::TextConfirm) => vec![Action::AnnotateGotoLineConfirm],
            Some(KeyAction::TextBackspace) => vec![Action::AnnotateGotoLineBackspace],
            _ => match plain_char(key) {
                Some(c) if c.is_ascii_digit() => vec![Action::AnnotateGotoLineChar(c)],
                _ => Vec::new(),
            },
        };
    }

    let diff_focused = ann.focus == crate::log_view::AnnotateFocus::Diff && ann.show_diff;
    let matched = km.match_key_in_scopes(
        &[
            KeymapScope::Annotate,
            KeymapScope::Modal,
            KeymapScope::Global,
        ],
        key,
        |a| match a {
            KeyAction::DiffSearchNext | KeyAction::DiffSearchPrev => {
                diff_focused && ann.diff.search.active
            }
            KeyAction::DiffSearch
            | KeyAction::DiffScrollLeft
            | KeyAction::DiffScrollRight
            | KeyAction::DiffScrollLeftFast
            | KeyAction::DiffScrollRightFast
            | KeyAction::ToggleDiffSoftWrap
            | KeyAction::CycleDiffWhitespace => diff_focused,
            KeyAction::ExtendSelectionUp | KeyAction::ExtendSelectionDown => !diff_focused,
            KeyAction::ContextMenu
            | KeyAction::Cancel
            | KeyAction::FocusNext
            | KeyAction::FocusPrev
            | KeyAction::Confirm
            | KeyAction::AnnotateGotoLine
            | KeyAction::AnnotateNavBack
            | KeyAction::AnnotateSelectionHistory
            | KeyAction::AnnotatePreviousRev
            | KeyAction::AnnotateThisRev
            | KeyAction::AnnotateToggleDiff
            | KeyAction::AnnotateToggleDetails
            | KeyAction::AnnotateIgnoreWhitespace
            | KeyAction::AnnotateDetectMoves
            | KeyAction::AnnotateToggleDateMode
            | KeyAction::AnnotateCycleColorMode
            | KeyAction::CopyHash
            | KeyAction::ToggleVisual
            | KeyAction::ToggleSideBySide
            | KeyAction::CycleDiffContext
            | KeyAction::PrevHunk
            | KeyAction::NextHunk
            | KeyAction::CursorDown
            | KeyAction::CursorUp
            | KeyAction::PageDown
            | KeyAction::PageUp
            | KeyAction::GotoTop
            | KeyAction::GotoBottom => true,
            _ => false,
        },
    );

    let action = match matched {
        Some(KeyAction::Cancel) => Some(Action::AnnotateEscape),
        Some(KeyAction::FocusNext | KeyAction::FocusPrev) => Some(Action::AnnotateToggleFocus),
        Some(KeyAction::Confirm) => Some(Action::AnnotateJumpToLog),
        Some(KeyAction::AnnotateGotoLine) => Some(Action::AnnotateGotoLineStart),
        Some(KeyAction::AnnotateNavBack) => Some(Action::AnnotateNavBack),
        Some(KeyAction::AnnotateSelectionHistory) => Some(Action::AnnotateShowSelectionHistory),
        Some(KeyAction::AnnotatePreviousRev) => Some(Action::AnnotatePreviousRev),
        Some(KeyAction::AnnotateThisRev) => Some(Action::AnnotateThisRev),
        Some(KeyAction::AnnotateToggleDiff) => Some(Action::AnnotateToggleDiff),
        Some(KeyAction::AnnotateToggleDetails) => Some(Action::AnnotateToggleCommitDetails),
        Some(KeyAction::AnnotateIgnoreWhitespace) => Some(Action::AnnotateToggleWhitespace),
        Some(KeyAction::AnnotateDetectMoves) => Some(Action::AnnotateToggleMoves),
        Some(KeyAction::AnnotateToggleDateMode) => Some(Action::AnnotateToggleDateMode),
        Some(KeyAction::AnnotateCycleColorMode) => Some(Action::AnnotateCycleColorMode),
        Some(KeyAction::CopyHash) => Some(Action::AnnotateCopyHash),
        Some(KeyAction::ToggleVisual) => Some(Action::AnnotateToggleVisual),
        Some(KeyAction::ToggleSideBySide) => {
            Some(Action::DiffToggleSideBySide(DiffScope::Annotate))
        }
        Some(KeyAction::CycleDiffContext) => Some(Action::DiffCycleContext(DiffScope::Annotate)),
        Some(KeyAction::ToggleDiffSoftWrap) => {
            Some(Action::DiffToggleSoftWrap(DiffScope::Annotate))
        }
        Some(KeyAction::CycleDiffWhitespace) => {
            Some(Action::DiffCycleWhitespace(DiffScope::Annotate))
        }
        Some(KeyAction::DiffSearch) => Some(Action::DiffSearchOpen(DiffScope::Annotate)),
        Some(KeyAction::DiffSearchNext) => Some(Action::DiffSearchJump {
            scope: DiffScope::Annotate,
            delta: 1,
            wrap: true,
        }),
        Some(KeyAction::DiffSearchPrev) => Some(Action::DiffSearchJump {
            scope: DiffScope::Annotate,
            delta: -1,
            wrap: true,
        }),
        Some(KeyAction::DiffScrollLeft) => Some(Action::DiffScrollHoriz(
            DiffScope::Annotate,
            -crate::diff_session::DIFF_HORIZ_SCROLL_STEP,
        )),
        Some(KeyAction::DiffScrollRight) => Some(Action::DiffScrollHoriz(
            DiffScope::Annotate,
            crate::diff_session::DIFF_HORIZ_SCROLL_STEP,
        )),
        Some(KeyAction::DiffScrollLeftFast) => {
            Some(Action::DiffScrollHoriz(DiffScope::Annotate, -16))
        }
        Some(KeyAction::DiffScrollRightFast) => {
            Some(Action::DiffScrollHoriz(DiffScope::Annotate, 16))
        }
        Some(KeyAction::PrevHunk) => Some(Action::DiffJumpHunk(DiffScope::Annotate, -1)),
        Some(KeyAction::NextHunk) => Some(Action::DiffJumpHunk(DiffScope::Annotate, 1)),
        Some(KeyAction::ContextMenu) => {
            let line_idx = ann.cursor;
            let anchor = state
                .hit_registry
                .find(
                    |t| matches!(t, HitTarget::AnnotateLine { line_idx: idx } if *idx == line_idx),
                )
                .map(|r| {
                    let x = r.rect.x + (r.rect.width / 2).min(r.rect.width.saturating_sub(1));
                    (x, r.rect.y)
                })
                .unwrap_or_else(|| {
                    (
                        state.terminal_area.x + state.terminal_area.width / 3,
                        state.terminal_area.y + 5,
                    )
                });
            Some(Action::OpenContextMenuForTarget {
                target: HitTarget::AnnotateLine { line_idx },
                anchor,
            })
        }
        Some(KeyAction::ExtendSelectionUp) => Some(Action::AnnotateMoveExtend(-1)),
        Some(KeyAction::ExtendSelectionDown) => Some(Action::AnnotateMoveExtend(1)),
        Some(KeyAction::CursorDown) => Some(if diff_focused {
            Action::DiffScroll(DiffScope::Annotate, 1)
        } else {
            Action::AnnotateMove(1)
        }),
        Some(KeyAction::CursorUp) => Some(if diff_focused {
            Action::DiffScroll(DiffScope::Annotate, -1)
        } else {
            Action::AnnotateMove(-1)
        }),
        Some(KeyAction::PageDown) => Some(if diff_focused {
            Action::DiffScroll(DiffScope::Annotate, 10)
        } else {
            Action::AnnotateMove(10)
        }),
        Some(KeyAction::PageUp) => Some(if diff_focused {
            Action::DiffScroll(DiffScope::Annotate, -10)
        } else {
            Action::AnnotateMove(-10)
        }),
        Some(KeyAction::GotoTop) => Some(if diff_focused {
            Action::DiffScroll(DiffScope::Annotate, crate::app::SCROLL_GOTO_TOP)
        } else {
            Action::AnnotateSelectLine {
                line_idx: 0,
                extend: ann.visual_anchor.is_some(),
            }
        }),
        Some(KeyAction::GotoBottom) => Some(if diff_focused {
            Action::DiffScroll(DiffScope::Annotate, crate::app::SCROLL_GOTO_BOTTOM)
        } else {
            Action::AnnotateSelectLine {
                line_idx: usize::MAX,
                extend: ann.visual_anchor.is_some(),
            }
        }),
        _ => None,
    };
    action.into_iter().collect()
}

fn route_push_dialog_key(key: &KeyEvent, state: &AppState) -> Vec<Action> {
    let Some(pd) = state.modal_stack.push_dialog() else {
        return vec![Action::PushEscape];
    };
    let km = &state.config.keymap;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    if pd.editing_target {
        let matched = km.match_key_in_scopes(&[KeymapScope::TextInput], key, |a| {
            matches!(
                a,
                KeyAction::TextCancel
                    | KeyAction::TextConfirm
                    | KeyAction::TextComplete
                    | KeyAction::TextMoveUp
                    | KeyAction::TextMoveDown
                    | KeyAction::TextBackspace
                    | KeyAction::TextSelectAll
                    | KeyAction::TextClearLine
            )
        });
        return match matched {
            Some(KeyAction::TextCancel) => vec![Action::PushEditTargetCancel],
            Some(KeyAction::TextConfirm) => vec![Action::PushEditTargetConfirm],
            Some(KeyAction::TextComplete) => vec![Action::PushEditTargetAcceptCompletion(None)],
            Some(KeyAction::TextMoveUp) => vec![Action::PushEditTargetMoveCompletion(-1)],
            Some(KeyAction::TextMoveDown) => vec![Action::PushEditTargetMoveCompletion(1)],
            Some(KeyAction::TextBackspace) => vec![Action::PushEditTargetBackspace],
            Some(KeyAction::TextSelectAll) => vec![Action::PushEditTargetSelectAll],
            Some(KeyAction::TextClearLine) => vec![Action::PushEditTargetClear],
            _ => match key.code {
                KeyCode::Char(c) if !ctrl && !alt && !c.is_control() => {
                    vec![Action::PushEditTargetChar(c)]
                }
                _ => Vec::new(),
            },
        };
    }

    if pd.picking_remote {
        // The remote picker has no text field, so every `[modal]` cursor binding
        // (including user-remapped plain letters) applies as configured.
        let matched = km.match_key_in_scopes(&[KeymapScope::Modal], key, |a| {
            matches!(
                a,
                KeyAction::CursorUp
                    | KeyAction::CursorDown
                    | KeyAction::Cancel
                    | KeyAction::Confirm
            )
        });
        return match matched {
            Some(KeyAction::Cancel | KeyAction::Confirm) => vec![Action::PushToggleRemotePicker],
            Some(KeyAction::CursorUp) => vec![Action::PushMoveRemotePicker(-1)],
            Some(KeyAction::CursorDown) => vec![Action::PushMoveRemotePicker(1)],
            _ => Vec::new(),
        };
    }

    use crate::log_view::PushDialogFocus;
    let diff_focused = pd.show_diff && pd.focus == PushDialogFocus::Files;
    let matched = km.match_key_in_scopes(
        &[KeymapScope::PushDialog, KeymapScope::Modal],
        key,
        |a| match a {
            KeyAction::ToggleSideBySide
            | KeyAction::CycleDiffContext
            | KeyAction::PrevHunk
            | KeyAction::NextHunk => pd.show_diff,
            KeyAction::PrevCommit | KeyAction::NextCommit => {
                pd.focus == PushDialogFocus::Files && !pd.show_diff
            }
            KeyAction::Cancel
            | KeyAction::FocusNext
            | KeyAction::FocusPrev
            | KeyAction::PushConfirm
            | KeyAction::ModalActionAlt
            | KeyAction::PushEditTarget
            | KeyAction::PushCycleRemote
            | KeyAction::PushDefineRemote
            | KeyAction::PushCycleTags
            | KeyAction::PushCycleForce
            | KeyAction::PushToggleUpstream
            | KeyAction::PushToggleNoVerify
            | KeyAction::PushToggleDiff
            | KeyAction::Confirm
            | KeyAction::CursorDown
            | KeyAction::CursorUp
            | KeyAction::PageDown
            | KeyAction::PageUp
            | KeyAction::GotoTop
            | KeyAction::GotoBottom => true,
            _ => false,
        },
    );

    match matched {
        Some(KeyAction::Cancel) => vec![Action::PushEscape],
        Some(KeyAction::FocusNext) => vec![Action::PushFocusNext],
        Some(KeyAction::FocusPrev) => vec![Action::PushFocusPrev],
        Some(KeyAction::PushConfirm | KeyAction::ModalActionAlt) => vec![Action::PushConfirm],
        Some(KeyAction::PushEditTarget) => vec![Action::PushStartEditTarget],
        Some(KeyAction::PushCycleRemote) if pd.remotes.is_empty() => {
            vec![Action::PushDefineRemote]
        }
        Some(KeyAction::PushCycleRemote) => vec![Action::PushToggleRemotePicker],
        Some(KeyAction::PushDefineRemote) if pd.remotes.is_empty() => {
            vec![Action::PushDefineRemote]
        }
        Some(KeyAction::PushCycleTags) => vec![Action::PushCycleTags],
        Some(KeyAction::PushCycleForce) => vec![Action::PushCycleForce],
        Some(KeyAction::PushToggleUpstream) => vec![Action::PushToggleSetUpstream],
        Some(KeyAction::PushToggleNoVerify) => vec![Action::PushToggleNoVerify],
        Some(KeyAction::PushToggleDiff) => vec![Action::PushToggleDiff],
        Some(KeyAction::ToggleSideBySide) => vec![Action::DiffToggleSideBySide(DiffScope::Push)],
        Some(KeyAction::CycleDiffContext) => vec![Action::DiffCycleContext(DiffScope::Push)],
        Some(KeyAction::PrevHunk) => vec![Action::DiffJumpHunk(DiffScope::Push, -1)],
        Some(KeyAction::NextHunk) => vec![Action::DiffJumpHunk(DiffScope::Push, 1)],
        Some(KeyAction::PrevCommit) => vec![Action::PushMoveCommit(-1)],
        Some(KeyAction::NextCommit) => vec![Action::PushMoveCommit(1)],
        Some(KeyAction::Confirm) => match pd.focus {
            PushDialogFocus::Target => vec![Action::PushStartEditTarget],
            PushDialogFocus::Files => vec![Action::PushToggleDiff],
            PushDialogFocus::Commits => vec![Action::PushConfirm],
        },
        Some(KeyAction::CursorDown) => match pd.focus {
            PushDialogFocus::Commits => vec![Action::PushMoveCommit(1)],
            PushDialogFocus::Files if diff_focused => vec![Action::DiffScroll(DiffScope::Push, 1)],
            PushDialogFocus::Files => vec![Action::PushMoveFile(1)],
            PushDialogFocus::Target => vec![Action::PushFocusNext],
        },
        Some(KeyAction::CursorUp) => match pd.focus {
            PushDialogFocus::Commits => vec![Action::PushMoveCommit(-1)],
            PushDialogFocus::Files if diff_focused => {
                vec![Action::DiffScroll(DiffScope::Push, -1)]
            }
            PushDialogFocus::Files => vec![Action::PushMoveFile(-1)],
            PushDialogFocus::Target => Vec::new(),
        },
        Some(KeyAction::PageDown) => match pd.focus {
            PushDialogFocus::Commits => vec![Action::PushMoveCommit(10)],
            PushDialogFocus::Files if diff_focused => vec![Action::DiffScroll(DiffScope::Push, 10)],
            PushDialogFocus::Files => vec![Action::PushMoveFile(10)],
            PushDialogFocus::Target => Vec::new(),
        },
        Some(KeyAction::PageUp) => match pd.focus {
            PushDialogFocus::Commits => vec![Action::PushMoveCommit(-10)],
            PushDialogFocus::Files if diff_focused => {
                vec![Action::DiffScroll(DiffScope::Push, -10)]
            }
            PushDialogFocus::Files => vec![Action::PushMoveFile(-10)],
            PushDialogFocus::Target => Vec::new(),
        },
        Some(KeyAction::GotoTop) => match pd.focus {
            PushDialogFocus::Commits => vec![Action::PushSelectCommit(0)],
            PushDialogFocus::Files if diff_focused => vec![Action::DiffScroll(
                DiffScope::Push,
                crate::app::SCROLL_GOTO_TOP,
            )],
            PushDialogFocus::Files => vec![Action::PushSelectFile(0)],
            PushDialogFocus::Target => Vec::new(),
        },
        Some(KeyAction::GotoBottom) => match pd.focus {
            PushDialogFocus::Commits => vec![Action::PushSelectCommit(usize::MAX)],
            PushDialogFocus::Files if diff_focused => vec![Action::DiffScroll(
                DiffScope::Push,
                crate::app::SCROLL_GOTO_BOTTOM,
            )],
            PushDialogFocus::Files => vec![Action::PushSelectFile(usize::MAX)],
            PushDialogFocus::Target => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn route_reflog_key(key: &KeyEvent, state: &AppState) -> Vec<Action> {
    use crate::log_view::ReflogFocus;
    let Some(rf) = state.modal_stack.reflog() else {
        return Vec::new();
    };
    let km = &state.config.keymap;
    if rf.diff.search.editing {
        return route_diff_search_editing_key(key, DiffScope::Reflog, km);
    }
    if let Some(action) =
        splitter_action_in_scopes(key, km, &[KeymapScope::Reflog, KeymapScope::Global])
    {
        return vec![action];
    }

    let diff_focused = rf.focus == ReflogFocus::Diff;
    let matched = if diff_focused
        && let Some(a) = km.match_key_in_scopes(&[KeymapScope::Diff], key, |a| match a {
            KeyAction::DiffSearch
            | KeyAction::DiffScrollLeft
            | KeyAction::DiffScrollRight
            | KeyAction::DiffScrollLeftFast
            | KeyAction::DiffScrollRightFast
            | KeyAction::PrevHunk
            | KeyAction::NextHunk => true,
            KeyAction::DiffSearchNext | KeyAction::DiffSearchPrev => rf.diff.search.active,
            _ => false,
        }) {
        Some(a)
    } else {
        km.match_key_in_scopes(
            &[KeymapScope::Reflog, KeymapScope::Modal],
            key,
            |a| match a {
                KeyAction::PrevCommit | KeyAction::NextCommit => rf.focus == ReflogFocus::Changes,
                KeyAction::Confirm => rf.focus == ReflogFocus::Entries,
                KeyAction::Cancel
                | KeyAction::ModalClose
                | KeyAction::FocusNext
                | KeyAction::FocusPrev
                | KeyAction::CursorDown
                | KeyAction::CursorUp
                | KeyAction::PageDown
                | KeyAction::PageUp
                | KeyAction::GotoTop
                | KeyAction::GotoBottom
                | KeyAction::CycleDiffWhitespace
                | KeyAction::ToggleDiffSoftWrap
                | KeyAction::Checkout
                | KeyAction::NewBranch
                | KeyAction::ReflogCherryPick
                | KeyAction::ReflogReset
                | KeyAction::CopyHash
                | KeyAction::ReflogLoadMore
                | KeyAction::ReflogJumpInLog
                | KeyAction::ToggleSideBySide
                | KeyAction::CycleDiffContext => true,
                _ => false,
            },
        )
    };

    match matched {
        Some(KeyAction::Cancel) if rf.diff.search.active => {
            vec![Action::DiffSearchClose(DiffScope::Reflog)]
        }
        Some(KeyAction::Cancel | KeyAction::ModalClose) => vec![Action::CloseReflog],
        Some(KeyAction::FocusNext) => vec![Action::ReflogCycleFocus(false)],
        Some(KeyAction::FocusPrev) => vec![Action::ReflogCycleFocus(true)],
        Some(KeyAction::CursorDown) => match rf.focus {
            ReflogFocus::Entries => vec![Action::ReflogMove(1)],
            ReflogFocus::Changes => vec![Action::ReflogChangesMove(1)],
            ReflogFocus::Diff => vec![Action::ReflogDiffScroll(1)],
        },
        Some(KeyAction::CursorUp) => match rf.focus {
            ReflogFocus::Entries => vec![Action::ReflogMove(-1)],
            ReflogFocus::Changes => vec![Action::ReflogChangesMove(-1)],
            ReflogFocus::Diff => vec![Action::ReflogDiffScroll(-1)],
        },
        Some(KeyAction::PageDown) => match rf.focus {
            ReflogFocus::Entries => vec![Action::ReflogMove(10)],
            ReflogFocus::Changes => vec![Action::ReflogChangesMove(10)],
            ReflogFocus::Diff => vec![Action::ReflogDiffScroll(12)],
        },
        Some(KeyAction::PageUp) => match rf.focus {
            ReflogFocus::Entries => vec![Action::ReflogMove(-10)],
            ReflogFocus::Changes => vec![Action::ReflogChangesMove(-10)],
            ReflogFocus::Diff => vec![Action::ReflogDiffScroll(-12)],
        },
        Some(KeyAction::GotoTop) => match rf.focus {
            ReflogFocus::Entries => vec![Action::ReflogSelect(0)],
            ReflogFocus::Changes => vec![Action::ReflogChangesSelect(0)],
            ReflogFocus::Diff => vec![Action::ReflogDiffScroll(crate::app::SCROLL_GOTO_TOP)],
        },
        Some(KeyAction::GotoBottom) => match rf.focus {
            ReflogFocus::Entries => vec![Action::ReflogSelect(usize::MAX)],
            ReflogFocus::Changes => vec![Action::ReflogChangesSelect(usize::MAX)],
            ReflogFocus::Diff => vec![Action::ReflogDiffScroll(crate::app::SCROLL_GOTO_BOTTOM)],
        },
        Some(KeyAction::DiffSearch) => vec![Action::DiffSearchOpen(DiffScope::Reflog)],
        Some(KeyAction::DiffSearchNext) => vec![Action::DiffSearchJump {
            scope: DiffScope::Reflog,
            delta: 1,
            wrap: true,
        }],
        Some(KeyAction::DiffSearchPrev) => vec![Action::DiffSearchJump {
            scope: DiffScope::Reflog,
            delta: -1,
            wrap: true,
        }],
        Some(KeyAction::DiffScrollLeft) => vec![Action::DiffScrollHoriz(DiffScope::Reflog, -4)],
        Some(KeyAction::DiffScrollRight) => vec![Action::DiffScrollHoriz(DiffScope::Reflog, 4)],
        Some(KeyAction::DiffScrollLeftFast) => {
            vec![Action::DiffScrollHoriz(DiffScope::Reflog, -16)]
        }
        Some(KeyAction::DiffScrollRightFast) => {
            vec![Action::DiffScrollHoriz(DiffScope::Reflog, 16)]
        }
        Some(KeyAction::PrevHunk) => vec![Action::DiffJumpHunk(DiffScope::Reflog, -1)],
        Some(KeyAction::NextHunk) => vec![Action::DiffJumpHunk(DiffScope::Reflog, 1)],
        Some(KeyAction::PrevCommit) => vec![Action::ReflogMove(-1)],
        Some(KeyAction::NextCommit) => vec![Action::ReflogMove(1)],
        Some(KeyAction::CycleDiffWhitespace) => {
            vec![Action::DiffCycleWhitespace(DiffScope::Reflog)]
        }
        Some(KeyAction::ToggleDiffSoftWrap) => vec![Action::DiffToggleSoftWrap(DiffScope::Reflog)],
        Some(KeyAction::Checkout) => vec![Action::ReflogCheckoutSelected],
        Some(KeyAction::NewBranch) => vec![Action::ReflogNewBranchSelected],
        Some(KeyAction::ReflogCherryPick) => vec![Action::ReflogCherryPickSelected],
        Some(KeyAction::ReflogReset) => vec![Action::ReflogResetSelected],
        Some(KeyAction::CopyHash) => vec![Action::ReflogCopyHash],
        Some(KeyAction::ReflogLoadMore) => vec![Action::ReflogLoadMore],
        Some(KeyAction::ReflogJumpInLog | KeyAction::Confirm) => vec![Action::ReflogJumpInLog],
        Some(KeyAction::ToggleSideBySide) => vec![Action::ReflogToggleSideBySide],
        Some(KeyAction::CycleDiffContext) => vec![Action::ReflogCycleContext],
        _ => Vec::new(),
    }
}
