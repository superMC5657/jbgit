//! Key, mouse, and context-menu routing for the `[1 Commit]` staging workbench.

use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jbgit_core::PaneId;

use crate::app::{Action, AppState, ContextMenuItem, DiffScope, EditorMoveKind, PopupKind};
use crate::config::KeymapScope;
use crate::hit_test::{CommitOptionKind, HitTarget, StageDiffToolbarButton, StageToolbarButton};
use crate::keymap::{KeyAction, catalog};

const BRACKET_CHORD_WINDOW: Duration = Duration::from_millis(500);

pub(crate) fn route_commit_priority_key(key: &KeyEvent, state: &AppState) -> Option<Vec<Action>> {
    let km = &state.config.keymap;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    if state.focused_pane == PaneId::CommitMessageEditor {
        if state.stage_workbench.editing_author() {
            let matched = km.match_key_in_scopes(&[KeymapScope::TextInput], key, |a| {
                matches!(
                    a,
                    KeyAction::TextCancel
                        | KeyAction::TextConfirm
                        | KeyAction::TextComplete
                        | KeyAction::TextMoveUp
                        | KeyAction::TextMoveDown
                        | KeyAction::TextBackspace
                )
            });
            return Some(match matched {
                Some(KeyAction::TextCancel | KeyAction::TextConfirm) => {
                    vec![Action::CommitAuthorDone]
                }
                Some(KeyAction::TextComplete) => vec![Action::CommitAuthorAcceptCompletion],
                Some(KeyAction::TextMoveUp) => vec![Action::CommitAuthorCycleCompletion(-1)],
                Some(KeyAction::TextMoveDown) => vec![Action::CommitAuthorCycleCompletion(1)],
                Some(KeyAction::TextBackspace) => vec![Action::CommitAuthorBackspace],
                _ => match key.code {
                    KeyCode::Char(c) if !ctrl && !alt && !c.is_control() => {
                        vec![Action::CommitAuthorChar(c)]
                    }
                    _ => Vec::new(),
                },
            });
        }
        if let Some(actions) = crate::keymap::route_editor_dynamic_key(key, state) {
            return Some(actions);
        }
        let matched = km.match_key_in_scopes(&[KeymapScope::TextInput], key, |a| {
            matches!(
                a,
                KeyAction::TextCancel
                    | KeyAction::TextReformat
                    | KeyAction::TextConfirm
                    | KeyAction::TextDeleteWord
                    | KeyAction::TextBackspace
                    | KeyAction::TextDelete
                    | KeyAction::TextSelectAll
                    | KeyAction::TextClearLine
                    | KeyAction::TextUndo
                    | KeyAction::TextRedo
                    | KeyAction::TextMoveLeft
                    | KeyAction::TextMoveRight
                    | KeyAction::TextMoveUp
                    | KeyAction::TextMoveDown
                    | KeyAction::TextMoveHome
                    | KeyAction::TextMoveEnd
            )
        });
        return Some(match matched {
            Some(KeyAction::TextCancel) => vec![Action::FocusPane(PaneId::CommitChangesTree)],
            Some(KeyAction::TextReformat) => vec![Action::CommitEditorReformat],
            Some(KeyAction::TextConfirm) => vec![Action::CommitEditorNewline],
            Some(KeyAction::TextDeleteWord) => vec![Action::CommitEditorDeleteWord],
            Some(KeyAction::TextBackspace) => vec![Action::CommitEditorBackspace],
            Some(KeyAction::TextDelete) => vec![Action::CommitEditorDelete],
            Some(KeyAction::TextSelectAll) => vec![Action::CommitEditorSelectAll],
            Some(KeyAction::TextClearLine) => vec![Action::CommitEditorClearLine],
            Some(KeyAction::TextRedo) => vec![Action::CommitEditorRedo],
            Some(KeyAction::TextUndo) => vec![Action::CommitEditorUndo],
            Some(KeyAction::TextMoveLeft) => vec![Action::CommitEditorMove(EditorMoveKind::Left)],
            Some(KeyAction::TextMoveRight) => {
                vec![Action::CommitEditorMove(EditorMoveKind::Right)]
            }
            Some(KeyAction::TextMoveUp) => vec![Action::CommitEditorMove(EditorMoveKind::Up)],
            Some(KeyAction::TextMoveDown) => vec![Action::CommitEditorMove(EditorMoveKind::Down)],
            Some(KeyAction::TextMoveHome) => vec![Action::CommitEditorMove(EditorMoveKind::Home)],
            Some(KeyAction::TextMoveEnd) => vec![Action::CommitEditorMove(EditorMoveKind::End)],
            _ => match key.code {
                KeyCode::Char(c) if !ctrl && !alt => vec![Action::CommitEditorChar(c)],
                _ => Vec::new(),
            },
        });
    }

    if state.focused_pane == PaneId::CommitDiffPreview {
        if crate::input::keyboard::workspace_diff_search_input(state) == Some(DiffScope::Stage) {
            return Some(crate::input::keyboard::route_diff_search_editing_key(
                key,
                DiffScope::Stage,
                km,
            ));
        }
        // Support `]c` / `[c` hunk jump sequence without accidentally triggering `c` shortcuts.
        if km.matches_action_in_scopes(&[KeymapScope::Diff], key, &KeyAction::FocusCommitMsg)
            && state
                .stage_workbench
                .bracket_jump_at()
                .is_some_and(|t| t.elapsed() < BRACKET_CHORD_WINDOW)
        {
            return Some(vec![Action::StageClearBracketJump]);
        }
    }

    None
}

pub(crate) fn route_stage_left_click(
    target: HitTarget,
    state: &AppState,
    col: u16,
    row: u16,
    ctrl: bool,
    shift: bool,
    is_double: bool,
) -> Result<Vec<Action>, HitTarget> {
    match target {
        HitTarget::ChangesTreeNode {
            node_id,
            on_hover_action_icon,
            ..
        } => {
            let idx = node_id.0 as usize;
            if on_hover_action_icon {
                let group_kind = state
                    .stage_workbench
                    .rows()
                    .get(idx)
                    .map(|r| r.group_kind());
                let mut actions = vec![
                    Action::FocusPane(PaneId::CommitChangesTree),
                    Action::SelectCommitStageRow(idx),
                ];
                if let Some(gk) = group_kind {
                    if gk.can_stage() {
                        actions.push(Action::StageActionSelected);
                    } else if gk.can_unstage() {
                        actions.push(Action::UnstageActionSelected);
                    }
                }
                return Ok(actions);
            }
            if ctrl {
                return Ok(vec![
                    Action::FocusPane(PaneId::CommitChangesTree),
                    Action::StageToggleMulti(idx),
                ]);
            }
            let mut actions = vec![
                Action::FocusPane(PaneId::CommitChangesTree),
                Action::SelectCommitStageRow(idx),
            ];
            if is_double && let Some(r) = state.stage_workbench.rows().get(idx) {
                if r.is_container() {
                    actions.push(Action::StageToggleRow(idx));
                } else {
                    actions.push(Action::FocusPane(PaneId::CommitDiffPreview));
                }
            }
            Ok(actions)
        }
        HitTarget::StageToolbar(btn) => Ok(match btn {
            StageToolbarButton::Refresh => vec![Action::RefreshAll],
            StageToolbarButton::StageAllTracked => vec![Action::StageAllTracked],
            StageToolbarButton::Stash => vec![Action::StashAll],
            StageToolbarButton::GroupByDir => vec![Action::StageToggleGroupByDir],
            StageToolbarButton::ToggleDiff => vec![Action::StageToggleDiffCollapsed],
            StageToolbarButton::Options => vec![Action::OpenContextMenu {
                anchor: (col, row.saturating_add(1)),
                items: stage_options_menu_items(state),
                depth: 0,
            }],
        }),
        HitTarget::StageResolveConflicts => Ok(vec![Action::OngoingResolve]),
        HitTarget::StageDiffToolbar(btn) => Ok(match btn {
            StageDiffToolbarButton::SwitchSide => vec![Action::StageDiffSwitchSide],
            StageDiffToolbarButton::SideBySide => {
                vec![Action::DiffToggleSideBySide(DiffScope::Stage)]
            }
            StageDiffToolbarButton::Context => vec![Action::DiffCycleContext(DiffScope::Stage)],
            StageDiffToolbarButton::Whitespace => {
                vec![Action::DiffCycleWhitespace(DiffScope::Stage)]
            }
            StageDiffToolbarButton::SoftWrap => {
                vec![Action::DiffToggleSoftWrap(DiffScope::Stage)]
            }
            StageDiffToolbarButton::PrevHunk => vec![Action::DiffJumpHunk(DiffScope::Stage, -1)],
            StageDiffToolbarButton::NextHunk => vec![Action::DiffJumpHunk(DiffScope::Stage, 1)],
            StageDiffToolbarButton::Close => vec![Action::StageToggleDiffCollapsed],
        }),
        HitTarget::DiffHunkAction { hunk_idx, action } => Ok(vec![
            Action::FocusPane(PaneId::CommitDiffPreview),
            Action::ApplyStageDiffHunk(hunk_idx, action),
        ]),
        HitTarget::StageDiffGutter {
            row_idx,
            staged_range_idx,
        } => Ok(vec![
            Action::StageDiffClearVisualAnchor,
            Action::FocusPane(PaneId::CommitDiffPreview),
            Action::OpenThreeWayInspector {
                row_idx: Some(row_idx),
                range_idx: staged_range_idx,
            },
        ]),
        HitTarget::StageDiffLine { row_idx } => Ok(vec![
            Action::StageDiffSelectLine {
                row_idx,
                extend: shift,
            },
            Action::FocusPane(PaneId::CommitDiffPreview),
        ]),
        HitTarget::CommitEditorArea => Ok(vec![Action::CommitEditorFocusBody]),
        HitTarget::CommitEditorLine { visual_row, text_x } => Ok(vec![
            Action::CommitEditorFocusBody,
            Action::CommitEditorMove(EditorMoveKind::ToVisualCell {
                row: visual_row,
                col: usize::from(col.saturating_sub(text_x)),
            }),
        ]),
        HitTarget::CommitOption(kind) => Ok(match kind {
            CommitOptionKind::Amend => vec![Action::CommitToggleAmend],
            CommitOptionKind::Signoff => vec![Action::CommitToggleSignoff],
            CommitOptionKind::RunHooks => vec![Action::CommitToggleRunHooks],
            CommitOptionKind::AllowEmpty => vec![Action::CommitToggleAllowEmpty],
            CommitOptionKind::GpgSign => vec![Action::CommitCycleGpgSign],
            CommitOptionKind::AuthorToggle => vec![Action::CommitToggleAuthorInput],
            CommitOptionKind::AuthorInput => vec![Action::CommitFocusAuthorInput],
            CommitOptionKind::AuthorSuggestion => vec![Action::CommitAuthorAcceptCompletion],
            CommitOptionKind::History => vec![Action::OpenPopup {
                kind: PopupKind::CommitHistory,
                initial_query: String::new(),
            }],
            CommitOptionKind::Reformat => vec![Action::CommitEditorReformat],
            CommitOptionKind::ExternalEditor => vec![Action::OpenExternalEditorMessage],
        }),
        HitTarget::CommitButton { and_push } => Ok(vec![Action::SubmitCommit { and_push }]),
        HitTarget::UndoCommitButton => Ok(vec![Action::UndoLastCommit]),
        other => Err(other),
    }
}

fn append_stage_common_tail(state: &AppState, items: &mut Vec<ContextMenuItem>) {
    let refresh_sc = catalog::shortcut_for_action(
        state,
        &[crate::config::KeymapScope::Global],
        &KeyAction::Refresh,
    );
    items.push(ContextMenuItem::submenu(
        state.i18n.t("menu.stage.commit_options"),
        Some('z'),
        commit_options_menu_items(state),
    ));
    items.push(ContextMenuItem::submenu(
        state.i18n.t("menu.stage.view_options"),
        Some('o'),
        stage_options_menu_items(state),
    ));
    if let Some(kind) = state.ongoing_kind() {
        let ongoing_label = format!("{}…", state.i18n.ongoing_title(kind));
        items.push(ContextMenuItem::submenu(
            ongoing_label,
            None,
            crate::menus::ongoing_menu_items(state, kind),
        ));
    }
    items.push(ContextMenuItem::run(
        state.i18n.t("menu.stage.refresh_status"),
        Some('r'),
        refresh_sc.as_deref(),
        vec![Action::RefreshAll],
    ));
    items.push(ContextMenuItem::submenu(
        state.i18n.t("menu.stage.git_probes"),
        Some('p'),
        crate::input::menus::probe_submenu_items(state),
    ));
}

pub(crate) fn stage_tree_context_menu_items(state: &AppState, idx: usize) -> Vec<ContextMenuItem> {
    let mut items = crate::menus::stage_tree_menu_items(state, idx);
    let multi_sc = catalog::shortcut_for_action(
        state,
        &[crate::config::KeymapScope::Commit],
        &KeyAction::ToggleStageRowSelection,
    );
    items.push(ContextMenuItem::separator());
    if !state.stage_workbench.rows().is_empty() {
        items.push(ContextMenuItem::run(
            state.i18n.t("menu.stage.toggle_multi"),
            None,
            multi_sc.as_deref(),
            vec![Action::StageToggleMulti(idx)],
        ));
        if !state.stage_workbench.multi_selected().is_empty() {
            items.push(ContextMenuItem::run(
                state.i18n.t("menu.stage.clear_multi"),
                None,
                None,
                vec![Action::StageClearMultiSelection],
            ));
        }
    }
    append_stage_common_tail(state, &mut items);
    items
}

pub(crate) fn stage_empty_tree_context_menu_items(state: &AppState) -> Vec<ContextMenuItem> {
    let mut items = crate::menus::apply_patch_items(state);
    items.push(ContextMenuItem::separator());
    append_stage_common_tail(state, &mut items);
    items
}

pub(crate) fn commit_options_menu_items(state: &AppState) -> Vec<ContextMenuItem> {
    let check = |on: bool| if on { "✓" } else { " " };
    let i18n = &state.i18n;
    let sw = &state.stage_workbench;
    let sc = |a: &KeyAction| {
        catalog::shortcut_for_action(state, &[crate::config::KeymapScope::Commit], a)
    };
    let has_hooks = sw.precheck().has_commit_hooks;
    let gpg_label = match sw.gpg_sign() {
        Some(true) => i18n.t("view.commit.gpg_sign_on"),
        Some(false) => i18n.t("view.commit.gpg_sign_off"),
        None => {
            if sw.precheck().gpg_sign {
                i18n.t("view.commit.gpg_sign_auto_on")
            } else {
                i18n.t("view.commit.gpg_sign_auto_off")
            }
        }
    };
    let has_head = state
        .repo_snapshot
        .as_ref()
        .is_some_and(|s| s.head_oid.is_some());
    vec![
        ContextMenuItem::run(
            format!(
                "{} {}",
                check(sw.amend()),
                i18n.t("view.commit.amend_checkbox")
            ),
            Some('a'),
            sc(&KeyAction::ToggleAmend).as_deref(),
            vec![Action::CommitToggleAmend],
        ),
        ContextMenuItem::run(
            format!("{} {}", check(sw.signoff()), i18n.t("view.commit.sign_off")),
            Some('s'),
            sc(&KeyAction::ToggleSignoff).as_deref(),
            vec![Action::CommitToggleSignoff],
        ),
        ContextMenuItem::run(
            format!(
                "{} {}",
                check(sw.allow_empty()),
                i18n.t("view.commit.allow_empty")
            ),
            Some('e'),
            sc(&KeyAction::ToggleAllowEmpty).as_deref(),
            vec![Action::CommitToggleAllowEmpty],
        ),
        ContextMenuItem::run(
            format!(
                "{} {}",
                check(has_hooks && sw.run_hooks()),
                i18n.t("view.commit.hooks")
            ),
            Some('h'),
            sc(&KeyAction::ToggleHooks).as_deref(),
            vec![Action::CommitToggleRunHooks],
        )
        .enabled_if(has_hooks, i18n.t("toast.no_commit_hooks")),
        ContextMenuItem::run(
            format!("  {gpg_label}"),
            Some('g'),
            sc(&KeyAction::CycleGpgSign).as_deref(),
            vec![Action::CommitCycleGpgSign],
        ),
        ContextMenuItem::run(
            format!(
                "{} {}",
                check(sw.show_author_input()),
                i18n.t("view.commit.author")
            ),
            Some('u'),
            sc(&KeyAction::ToggleAuthor).as_deref(),
            vec![Action::CommitToggleAuthorInput],
        ),
        ContextMenuItem::run(
            i18n.t("help.action.commit_history"),
            Some('m'),
            sc(&KeyAction::CommitHistory).as_deref(),
            vec![Action::OpenPopup {
                kind: PopupKind::CommitHistory,
                initial_query: String::new(),
            }],
        ),
        ContextMenuItem::separator(),
        ContextMenuItem::run(
            i18n.t("view.commit.undo_commit_btn"),
            Some('z'),
            sc(&KeyAction::UndoLastCommit).as_deref(),
            vec![Action::UndoLastCommit],
        )
        .enabled_if(has_head, i18n.t("menu.log.uncommit_only_head")),
    ]
}

pub(crate) fn stage_options_menu_items(state: &AppState) -> Vec<ContextMenuItem> {
    let check = |on: bool| if on { "✓" } else { " " };
    let i18n = &state.i18n;
    let group_sc = catalog::shortcut_for_action(
        state,
        &[crate::config::KeymapScope::Commit],
        &KeyAction::ToggleGroup,
    );
    let expand_all_sc = catalog::shortcut_for_action(
        state,
        &[crate::config::KeymapScope::Commit],
        &KeyAction::ChangesExpandAll,
    );
    let collapse_all_sc = catalog::shortcut_for_action(
        state,
        &[crate::config::KeymapScope::Commit],
        &KeyAction::ChangesCollapseAll,
    );
    let diff_sc = catalog::shortcut_for_action(
        state,
        &[crate::config::KeymapScope::Commit],
        &KeyAction::ToggleCommitDiff,
    );
    let stash_sc = catalog::shortcut_for_action(
        state,
        &[crate::config::KeymapScope::Commit],
        &KeyAction::StashAllChanges,
    );
    vec![
        ContextMenuItem::run(
            format!(
                "{} {}",
                check(state.stage_workbench.tree_opts().group_by_dir),
                i18n.t("menu.stage.opt_group_by_dir")
            ),
            Some('g'),
            group_sc.as_deref(),
            vec![Action::StageToggleGroupByDir],
        ),
        ContextMenuItem::run(
            format!(
                "{} {}",
                check(state.stage_workbench.tree_opts().show_ignored),
                i18n.t("menu.stage.opt_show_ignored")
            ),
            Some('i'),
            None,
            vec![Action::StageToggleShowIgnored],
        ),
        ContextMenuItem::run(
            i18n.t("menu.stage.expand_all"),
            Some('e'),
            expand_all_sc.as_deref(),
            vec![Action::StageExpandAll(true)],
        ),
        ContextMenuItem::run(
            i18n.t("menu.stage.collapse_all"),
            Some('c'),
            collapse_all_sc.as_deref(),
            vec![Action::StageExpandAll(false)],
        ),
        ContextMenuItem::run(
            i18n.t("menu.stage.stage_all_tracked"),
            Some('a'),
            None,
            vec![Action::StageAllTracked],
        ),
        ContextMenuItem::separator(),
        ContextMenuItem::run(
            format!(
                "{} {}",
                check(!state.stage_workbench.diff_collapsed()),
                i18n.t("menu.stage.toggle_diff")
            ),
            Some('d'),
            diff_sc.as_deref(),
            vec![Action::StageToggleDiffCollapsed],
        ),
        ContextMenuItem::run(
            i18n.t("menu.stage.stash_all"),
            Some('s'),
            stash_sc.as_deref(),
            vec![Action::StashAll],
        ),
    ]
}
