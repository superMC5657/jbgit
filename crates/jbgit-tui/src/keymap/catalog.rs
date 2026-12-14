//! Single declarative `CommandCatalog` for domain command enablement, action
//! resolution, context-mode structural hints, and shadowing-aware shortcut
//! queries shared by keyboard routing, context menus, toolbars, footer hints,
//! and the `?` help palette.

use jbgit_core::{
    BranchNodeKind, ChangeRowKind, DetailsMode, FileStatusKind, GitOp, Oid, PaneId, RefKind,
    TodoAction, WorkspaceTab,
};
use jbgit_engine::StageDiffSide;

use crate::app::{
    Action, AppState, ChangesHost, DiffScope, PopupKind, SCROLL_GOTO_BOTTOM, SCROLL_GOTO_TOP,
};
use crate::config::KeymapScope;
use crate::dialogs::{
    ChoiceDialog, Dialog, InputDialog, InputIntent, InputValidation, MessageDialog, MessageIntent,
};
use crate::hit_test::StashButton;
use crate::views::truncate_to_width;

use super::KeyAction;
use super::actions::{git_status_probe_action, is_amend_diff, is_diff_focused, is_log_diff_zoomed};
use super::resolve::resolve_action_shortcut;

/// Result of resolving a domain command against the current [`AppState`].
pub type CommandResult = Result<Vec<Action>, String>;

/// High-level input/display context derived once from [`AppState`] and shared
/// across the footer bar and `?` help palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMode {
    FilterTextEditing,
    FilterBarNav,
    BranchSpeedSearch,
    ZoomedDiff,
    CommitEditor { editing_author: bool },
    Normal,
}

/// Structural (non-keybinding or fallback) hint surfaced by [`CommandCatalog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuralHint {
    pub key: String,
    pub label: String,
    pub action: Option<KeyAction>,
}

/// Structural hints for [`ContextMode::Normal`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NormalStructuralHints {
    pub leading: Option<StructuralHint>,
    pub after_primary: Option<StructuralHint>,
    pub help_trailing: Option<StructuralHint>,
}

const COMMIT_EDITOR_ACTIONS: [KeyAction; 12] = [
    KeyAction::Commit,
    KeyAction::CommitAndPush,
    KeyAction::ToggleAmend,
    KeyAction::ToggleSignoff,
    KeyAction::ToggleHooks,
    KeyAction::ToggleAllowEmpty,
    KeyAction::ToggleAuthor,
    KeyAction::CycleGpgSign,
    KeyAction::CommitHistory,
    KeyAction::EditCommitMessageExternal,
    KeyAction::ToggleCommitDiff,
    KeyAction::StashAllChanges,
];

const ALWAYS_IN_ADVANCED_TOOLS: [KeyAction; 10] = [
    KeyAction::ResetPaneLayout,
    KeyAction::Palette,
    KeyAction::ToggleGlyphMode,
    KeyAction::CycleGraphRenderer,
    KeyAction::GitStatusProbe,
    KeyAction::StashClear,
    // Bisect stays discoverable under `?` even in presets (e.g. jetbrains / vim)
    // that restore modifier shortcuts for it.
    KeyAction::BisectGood,
    KeyAction::BisectBad,
    KeyAction::BisectSkip,
    KeyAction::BisectReset,
];

pub const fn commit_editor_actions() -> &'static [KeyAction] {
    &COMMIT_EDITOR_ACTIONS
}

pub fn advanced_tool_actions(km: &crate::config::KeymapConfig) -> Vec<KeyAction> {
    let is_bound = |action: &KeyAction| {
        KeymapScope::WORKSPACE_SCOPES.iter().any(|&scope| {
            km.bindings_for(scope)
                .iter()
                .any(|b| b.run == *action && b.parsed_seq().is_some())
        })
    };
    KeyAction::all_active()
        .into_iter()
        .filter(|action| {
            action.is_workspace_command()
                && (!is_bound(action) || ALWAYS_IN_ADVANCED_TOOLS.contains(action))
        })
        .collect()
}

pub fn context_mode(state: &AppState) -> ContextMode {
    if state.active_tab == WorkspaceTab::Log && state.log.filter.editing_text {
        return ContextMode::FilterTextEditing;
    }
    if state.active_tab == WorkspaceTab::Log && state.log.filter.bar_focus.is_some() {
        return ContextMode::FilterBarNav;
    }
    if state.active_tab == WorkspaceTab::Log
        && state.focused_pane == PaneId::LogBranchesTree
        && (state.log.branches.searching
            || (state.config.keymap.tree_speed_search && !state.log.branches.query.is_empty()))
    {
        return ContextMode::BranchSpeedSearch;
    }
    if is_log_diff_zoomed(state) {
        return ContextMode::ZoomedDiff;
    }
    if state.active_tab == WorkspaceTab::Commit && state.focused_pane == PaneId::CommitMessageEditor
    {
        return ContextMode::CommitEditor {
            editing_author: state.stage_workbench.editing_author(),
        };
    }
    ContextMode::Normal
}

/// Verify chips/text shortcuts against the same priority route as actual input.
fn filter_hint_key(
    state: &AppState,
    scopes: &[KeymapScope],
    actions: &[KeyAction],
    check: impl Fn(&Action) -> bool,
) -> Option<String> {
    super::resolve::routed_hint_key(
        &state.config.keymap,
        scopes,
        actions,
        |key| matches!(crate::input::route_key(key, state).as_slice(), [action] if check(action)),
    )
}

pub fn filter_editing_hints(state: &AppState) -> Vec<StructuralHint> {
    let scopes = &[KeymapScope::FilterBar, KeymapScope::TextInput];
    use KeyAction::*;
    [
        (
            filter_hint_key(
                state,
                scopes,
                &[TextConfirm, TextCancel, TextMoveDown],
                |a| matches!(a, Action::FilterTextDone),
            ),
            "view.footer.pill.back_to_commits",
        ),
        (
            filter_hint_key(state, scopes, &[TextComplete, TextToggleMask], |a| {
                matches!(a, Action::FilterBarStep(_))
            }),
            "view.footer.pill.filter_options",
        ),
        (
            filter_hint_key(state, scopes, &[FilterToggleRegex], |a| {
                matches!(a, Action::ToggleFilterRegex)
            }),
            "view.footer.pill.regex",
        ),
        (
            filter_hint_key(state, scopes, &[FilterToggleCase], |a| {
                matches!(a, Action::ToggleFilterCase)
            }),
            "view.footer.pill.case",
        ),
    ]
    .into_iter()
    .filter_map(|(key, label)| {
        Some(StructuralHint {
            key: key?,
            label: state.i18n.t(label).to_string(),
            action: None,
        })
    })
    .collect()
}

pub fn filter_bar_nav_hints(state: &AppState) -> Vec<StructuralHint> {
    use crate::log_view::FilterBarItem;
    use KeyAction::*;
    let scopes = &[KeymapScope::FilterBar];
    let previous = filter_hint_key(state, scopes, &[FocusPrev], |a| {
        matches!(a, Action::FilterBarStep(-1))
    });
    let next = filter_hint_key(state, scopes, &[FocusNext], |a| {
        matches!(a, Action::FilterBarStep(1))
    });
    let step = match (previous, next) {
        (Some(prev), Some(next)) => Some(format!("{prev}/{next}")),
        (prev, next) => prev.or(next),
    };
    let activate_label = match state.log.filter.bar_focus {
        Some(FilterBarItem::Regex | FilterBarItem::Case | FilterBarItem::NoMerges) => {
            "view.footer.pill.toggle_option"
        }
        Some(FilterBarItem::Chip(_)) => "view.footer.pill.edit",
        Some(FilterBarItem::RangeClear | FilterBarItem::ClearAll) => {
            "view.footer.pill.clear_filters"
        }
        Some(FilterBarItem::Presentation) => "view.footer.pill.menu",
        _ => return Vec::new(),
    };
    let can_clear = matches!(state.log.filter.bar_focus, Some(FilterBarItem::Chip(field)) if field.is_active(&state.log.filter.spec));
    [
        (
            filter_hint_key(state, scopes, &[FilterBarBlur], |a| {
                matches!(a, Action::FilterBarBlur)
            }),
            "view.footer.pill.back_to_commits",
        ),
        (
            filter_hint_key(state, scopes, &[Confirm], |a| {
                matches!(a, Action::FilterBarActivate)
            }),
            activate_label,
        ),
        (step, "view.footer.pill.filter_options"),
        (
            can_clear
                .then(|| {
                    filter_hint_key(state, scopes, &[FilterBarClear], |a| {
                        matches!(a, Action::FilterBarClearFocused)
                    })
                })
                .flatten(),
            "view.footer.pill.clear_item",
        ),
    ]
    .into_iter()
    .filter_map(|(key, label)| {
        Some(StructuralHint {
            key: key?,
            label: state.i18n.t(label).to_string(),
            action: None,
        })
    })
    .collect()
}

pub fn branch_speed_search_hints(state: &AppState) -> Vec<StructuralHint> {
    let t = |k: &str| state.i18n.t(k).to_string();
    let km = &state.config.keymap;
    vec![
        StructuralHint {
            key: t("view.footer.pill.type_key"),
            label: t("view.footer.pill.filter"),
            action: None,
        },
        StructuralHint {
            key: km.hint_key(&[KeymapScope::TextInput], &KeyAction::TextConfirm),
            label: t("view.footer.pill.apply"),
            action: None,
        },
        StructuralHint {
            key: km.hint_key(&[KeymapScope::TextInput], &KeyAction::TextCancel),
            label: t("view.footer.pill.cancel"),
            action: None,
        },
    ]
}

pub fn commit_editor_structural_hints(state: &AppState, editing_author: bool) -> StructuralHint {
    let t = |k: &str| state.i18n.t(k).to_string();
    let km = &state.config.keymap;
    if editing_author {
        StructuralHint {
            key: km.hint_keys_joined(
                &[KeymapScope::TextInput],
                &[KeyAction::TextConfirm, KeyAction::TextCancel],
                "/",
            ),
            label: t("view.footer.pill.apply"),
            action: None,
        }
    } else {
        StructuralHint {
            key: km.hint_key(&[KeymapScope::TextInput], &KeyAction::TextCancel),
            label: state.i18n.t("help.action.back_to_changes").to_string(),
            action: None,
        }
    }
}

/// The table owns its directional bindings even if a neighboring pane is
/// hidden. Otherwise an overlapping binding in a lower scope could run.
pub(super) fn captures_log_table_direction(state: &AppState, run: &KeyAction) -> bool {
    state.active_tab == WorkspaceTab::Log
        && state.focused_pane == PaneId::LogCommitTable
        && matches!(run, KeyAction::NavLeft | KeyAction::NavRight)
        && context_mode(state) == ContextMode::Normal
        && !state.log.speed_search.editing
}

/// Unlike Tab, horizontal navigation never wraps or skips over a hidden column.
fn log_table_neighbor(state: &AppState, run: &KeyAction) -> Option<PaneId> {
    if !captures_log_table_direction(state, run)
        || state.terminal_area.height < crate::views::MIN_TERMINAL_HEIGHT
    {
        return None;
    }
    let pane = match run {
        KeyAction::NavLeft => PaneId::LogBranchesTree,
        KeyAction::NavRight => PaneId::LogChangesTree,
        _ => return None,
    };
    // During footer planning the current frame body is not yet known.
    // Branches and Changes still use the same split geometry as rendering.
    let body = state.log_body.unwrap_or(state.terminal_area);
    crate::views::log::log_pane_is_visible(state, pane, body).then_some(pane)
}

/// Advertise reachable single-stroke shortcuts. A chord could be interrupted
/// by priority keys between strokes (e.g. Esc cancels its pending prefix).
pub(crate) fn log_table_shortcut(state: &AppState, action: &KeyAction) -> Option<String> {
    log_single_key(
        state,
        action,
        &[KeymapScope::Log, KeymapScope::Global],
        |key| crate::input::keyboard::log_table_key_reaches_keymap(&key, state),
    )
}

pub(crate) fn compare_direction_hint(state: &AppState) -> Option<StructuralHint> {
    let run = KeyAction::SwapCompareDirection;
    if !state.modal_stack.is_empty() || !is_action_applicable(&run, state) {
        return None;
    }
    let mut scopes = super::actions::scopes_for_context(state);
    if is_log_diff_zoomed(state) {
        // Zoomed Diff also accepts this one Log action.
        scopes.push(KeymapScope::Log);
    }
    let key = log_single_key(state, &run, &scopes, |key| {
        matches!(
            crate::input::keyboard::route_key(key, state).as_slice(),
            [Action::SwapCompareDirection]
        )
    })?;
    Some(StructuralHint {
        key,
        label: footer_pill_label(state, &run, None),
        action: Some(run),
    })
}

fn log_single_key(
    state: &AppState,
    action: &KeyAction,
    scopes: &[KeymapScope],
    reaches: impl Fn(crossterm::event::KeyEvent) -> bool,
) -> Option<String> {
    if !is_action_applicable(action, state) {
        return None;
    }

    // Explicit footer opt-ins outrank implicit defaults, including aliases
    // appended after a built-in key.
    [Some(true), None].into_iter().find_map(|visibility| {
        scopes
            .iter()
            .copied()
            .flat_map(|scope| state.config.keymap.bindings_for(scope))
            .filter(|b| b.run == *action && b.show_hint == visibility)
            .find_map(|b| {
                let [stroke] = b.parsed_seq()?.strokes.as_slice() else {
                    return None;
                };
                let key = stroke.as_event();
                if !reaches(key) {
                    return None;
                }
                match super::check_scopes(&[key], state) {
                    super::MatchResult::Exact(active)
                        if active.run == *action && active.show_hint == visibility =>
                    {
                        active.display_key().map(str::to_owned)
                    }
                    _ => None,
                }
            })
    })
}

pub(crate) fn log_table_hints(state: &AppState) -> Vec<StructuralHint> {
    if state.focused_pane != PaneId::LogCommitTable || !state.modal_stack.is_empty() {
        return Vec::new();
    }
    let mut hints = Vec::new();
    for run in [KeyAction::NavLeft, KeyAction::NavRight] {
        let Some(pane) = log_table_neighbor(state, &run) else {
            continue;
        };
        let mut key = log_table_shortcut(state, &run);
        // On compact layouts show only the direct shortcut. Enter is not an
        // alias when it would load more, expand a merge or confirm aggregation.
        if run == KeyAction::NavRight
            && (!hints.is_empty() || key.is_none())
            && matches!(
                confirm_pane_actions(state).as_slice(),
                [Action::FocusPane(PaneId::LogChangesTree)]
            )
            && let Some(confirm) = log_table_shortcut(state, &KeyAction::Confirm)
        {
            key = Some(match key {
                Some(nav) => format!("{nav}/{confirm}"),
                None => confirm,
            });
        }
        if let Some(key) = key {
            hints.push(StructuralHint {
                key,
                label: state.i18n.pane_title(pane).to_string(),
                action: Some(run),
            });
        }
    }
    hints
}

/// A single enabled key in the real normal workspace scope stack. Unlike
/// executing a menu binding this doesn't require rendered mouse hit regions.
pub(crate) fn workspace_hint_key(state: &AppState, action: KeyAction) -> Option<String> {
    if !is_action_applicable(&action, state) {
        return None;
    }
    super::resolve::routed_hint_key(
        &state.config.keymap,
        &super::actions::scopes_for_context(state),
        std::slice::from_ref(&action),
        |key| {
            crate::input::keyboard::workspace_key_reaches_keymap(&key, state)
                && matches!(super::check_scopes(&[key], state), super::MatchResult::Exact(active) if active.run == action && active.show_hint != Some(false))
        },
    )
}

pub fn normal_structural_hints(state: &AppState) -> NormalStructuralHints {
    let hint = |action, label| {
        Some(StructuralHint {
            key: workspace_hint_key(state, action)?,
            label: state.i18n.t(label).to_string(),
            action: None,
        })
    };
    let confirm = |label| {
        hint(KeyAction::Confirm, label).map(|mut h| {
            h.action = Some(KeyAction::Confirm);
            h
        })
    };
    let in_branch_tree =
        state.active_tab == WorkspaceTab::Log && state.focused_pane == PaneId::LogBranchesTree;
    let filter_speed_search = in_branch_tree && state.config.keymap.tree_speed_search;

    let leading = if filter_speed_search {
        Some(StructuralHint {
            key: state.i18n.t("view.footer.pill.type_key").to_string(),
            label: state.i18n.t("view.footer.pill.search").to_string(),
            action: None,
        })
    } else {
        match confirm_pane_actions(state).as_slice() {
            [Action::BranchesApplyFilter] => confirm("view.footer.pill.filter"),
            [Action::ChangesExpand(_, true)] => confirm("view.footer.pill.expand"),
            [Action::ChangesExpand(_, false)] => confirm("view.footer.pill.collapse"),
            [Action::ConfirmLoadManyChanges] => confirm("view.footer.pill.load"),
            [.., Action::FocusLogDiff] => confirm("view.footer.pill.diff"),
            [Action::FocusPane(PaneId::StashDiffPreview)] => confirm("view.footer.pill.inspect"),
            [Action::FocusPane(PaneId::ConsoleOutputDetail)] => confirm("view.footer.pill.detail"),
            _ => None,
        }
    };

    let after_primary = match cancel_pane_actions(state).as_slice() {
        [.., Action::FocusPane(_)] => Some("view.footer.pill.back"),
        [Action::DiffSearchClose(_)] => Some("view.footer.pill.cancel_search"),
        [Action::StageDiffToggleVisual] => Some("view.footer.pill.exit_selection"),
        _ => None,
    }
    .and_then(|label| {
        hint(KeyAction::Cancel, label).map(|mut h| {
            h.action = Some(KeyAction::Cancel);
            h
        })
    })
    .or_else(|| {
        if state.focused_pane == PaneId::CommitChangesTree
            && !state.stage_workbench.diff_collapsed()
            && matches!(
                confirm_pane_actions(state).as_slice(),
                [Action::FocusPane(PaneId::CommitDiffPreview)]
            )
        {
            confirm("view.footer.pill.diff")
        } else {
            None
        }
    });

    let help_trailing = (state.active_tab == WorkspaceTab::Console
        && state.focused_pane == PaneId::ConsoleOutputDetail)
        .then(|| hint(KeyAction::Cancel, "help.action.back_to_commands"))
        .flatten();

    NormalStructuralHints {
        leading,
        after_primary,
        help_trailing,
    }
}

pub fn footer_pill_label(state: &AppState, run: &KeyAction, fallback_desc: Option<&str>) -> String {
    let key = match run {
        KeyAction::CompareOrDiff | KeyAction::CompareVersions
            if state.active_tab == WorkspaceTab::Log
                && (state.focused_pane == PaneId::LogChangesTree
                    || (state.focused_pane == PaneId::LogDetailsDiff
                        && !state.log_diff_is_visible())) =>
        {
            Some("view.footer.pill.diff_toggle")
        }
        KeyAction::SwapCompareDirection if state.log.cycles_branch_direction() => {
            Some("view.footer.pill.cycle_range")
        }
        KeyAction::ZoomDiff if is_log_diff_zoomed(state) => Some("view.footer.pill.exit_zoom"),
        _ => run.footer_pill_key(),
    };
    match key {
        Some(k) => state.i18n.t(k).to_string(),
        None if matches!(run, KeyAction::Noop) => String::new(),
        None => fallback_desc.unwrap_or(run.as_str()).to_string(),
    }
}

pub fn localized_action_desc(
    state: &AppState,
    run: &KeyAction,
    fallback_desc: Option<&str>,
) -> String {
    if *run == KeyAction::SwapCompareDirection && state.log.cycles_branch_direction() {
        return state.i18n.t("menu.log.cycle_branch_direction").to_string();
    }
    let i18n_key = format!("help.action.{}", run.as_str());
    let loc = state.i18n.t(&i18n_key);
    if loc != i18n_key {
        loc.to_string()
    } else if let Some(d) = fallback_desc {
        d.to_string()
    } else {
        run.as_str().to_string()
    }
}

const fn diff_scope(state: &AppState) -> DiffScope {
    match state.active_tab {
        WorkspaceTab::Commit => DiffScope::Stage,
        WorkspaceTab::Stash => DiffScope::Stash,
        _ => DiffScope::Log,
    }
}

fn is_diff_search_active(state: &AppState) -> bool {
    match state.active_tab {
        WorkspaceTab::Log => state.log.details.diff.search.active,
        WorkspaceTab::Commit => state.stage_workbench.diff_search().active,
        WorkspaceTab::Stash => state.stash.diff().search.active,
        WorkspaceTab::Console => false,
    }
}

fn is_stash_changes_dir_selected(state: &AppState) -> bool {
    state.active_tab == WorkspaceTab::Stash
        && state.focused_pane == PaneId::StashDiffPreview
        && state
            .stash
            .changes()
            .change_rows(&state.diff_caches)
            .get(state.stash.changes().selected)
            .is_some_and(|r| matches!(r.kind, ChangeRowKind::Dir { .. }))
}

pub fn is_action_applicable(run: &KeyAction, state: &AppState) -> bool {
    if !run.is_active() {
        return false;
    }
    if is_log_diff_zoomed(state) {
        return matches!(
            run,
            KeyAction::Quit
                | KeyAction::ForceQuit
                | KeyAction::Help
                | KeyAction::Cancel
                | KeyAction::PageDown
                | KeyAction::PageUp
                | KeyAction::DiffPageDown
                | KeyAction::CursorDown
                | KeyAction::CursorUp
                | KeyAction::GotoTop
                | KeyAction::GotoBottom
                | KeyAction::PrevHunk
                | KeyAction::NextHunk
                | KeyAction::PrevFile
                | KeyAction::NextFile
                | KeyAction::ToggleSideBySide
                | KeyAction::CycleDiffContext
                | KeyAction::CycleDiffWhitespace
                | KeyAction::ToggleDiffSoftWrap
                | KeyAction::DiffScrollLeft
                | KeyAction::DiffScrollRight
                | KeyAction::DiffScrollLeftFast
                | KeyAction::DiffScrollRightFast
                | KeyAction::DiffSearch
                | KeyAction::DiffSearchNext
                | KeyAction::DiffSearchPrev
                | KeyAction::ZoomDiff
                | KeyAction::ChooseParent
                | KeyAction::SwapCompareDirection
        ) && (!matches!(run, KeyAction::SwapCompareDirection)
            || state.log.details.is_comparing_versions()
            || state.log.branch_compare.is_some());
    }

    match run {
        KeyAction::Noop | KeyAction::Unknown(_) => false,
        KeyAction::ForceQuit => true,
        KeyAction::ContextMenu => match state.focused_pane {
            PaneId::CommitMessageEditor | PaneId::ConsoleOutputDetail => false,
            PaneId::LogDetailsDiff => state.log_diff_is_visible(),
            _ => true,
        },
        KeyAction::Confirm => matches!(
            state.focused_pane,
            PaneId::LogBranchesTree
                | PaneId::LogCommitTable
                | PaneId::LogChangesTree
                | PaneId::CommitChangesTree
                | PaneId::StashList
                | PaneId::ConsoleCommandList
        ) || state.has_details_commit_links(),
        KeyAction::Cancel => match state.focused_pane {
            PaneId::LogBranchesTree
            | PaneId::LogChangesTree
            | PaneId::LogDetailsDiff
            | PaneId::ConsoleOutputDetail
            | PaneId::StashDiffPreview
            | PaneId::CommitDiffPreview => true,
            PaneId::LogCommitTable => {
                state.log.graph.has_multi_selection()
                    || state.log.branch_compare.is_some()
                    || state.log.filter.saved_before_dir_history.is_some()
            }
            PaneId::CommitChangesTree => !state.stage_workbench.multi_selected().is_empty(),
            _ => false,
        },
        KeyAction::PageDown | KeyAction::PageUp => matches!(
            state.focused_pane,
            PaneId::LogBranchesTree
                | PaneId::LogCommitTable
                | PaneId::LogChangesTree
                | PaneId::LogDetailsDiff
                | PaneId::CommitChangesTree
                | PaneId::CommitDiffPreview
                | PaneId::StashList
                | PaneId::StashDiffPreview
                | PaneId::ConsoleCommandList
                | PaneId::ConsoleOutputDetail
        ),
        KeyAction::NavLeft | KeyAction::NavRight => {
            if state.focused_pane == PaneId::LogCommitTable {
                log_table_neighbor(state, run).is_some()
            } else if !is_diff_focused(state)
                && matches!(
                    state.focused_pane,
                    PaneId::LogBranchesTree | PaneId::LogChangesTree | PaneId::CommitChangesTree
                )
            {
                true
            } else if state.active_tab == WorkspaceTab::Stash
                && state.focused_pane == PaneId::StashList
            {
                matches!(run, KeyAction::NavRight)
            } else if state.active_tab == WorkspaceTab::Stash
                && state.focused_pane == PaneId::StashDiffPreview
            {
                is_stash_changes_dir_selected(state)
            } else {
                false
            }
        }
        KeyAction::ExtendSelectionDown | KeyAction::ExtendSelectionUp => matches!(
            state.focused_pane,
            PaneId::LogBranchesTree | PaneId::LogCommitTable | PaneId::CommitChangesTree
        ),
        KeyAction::GotoParent | KeyAction::GotoChild => {
            state.active_tab == WorkspaceTab::Log
                && state.focused_pane == PaneId::LogCommitTable
                && state.log_commit_at(state.log.graph.selected_idx).is_some()
        }
        KeyAction::CursorDownOnly | KeyAction::CursorUpOnly | KeyAction::GotoSecondParent => {
            state.active_tab == WorkspaceTab::Log && state.focused_pane == PaneId::LogCommitTable
        }
        KeyAction::DiffScrollLeftFast | KeyAction::DiffScrollRightFast => is_diff_focused(state),
        KeyAction::DiffPageDown => {
            is_log_diff_zoomed(state)
                || (state.active_tab == WorkspaceTab::Stash
                    && state.focused_pane == PaneId::StashDiffPreview)
        }
        KeyAction::Quit
        | KeyAction::Help
        | KeyAction::Refresh
        | KeyAction::TabCommit
        | KeyAction::TabLog
        | KeyAction::TabBranches
        | KeyAction::TabStash
        | KeyAction::TabConsole
        | KeyAction::FocusNext
        | KeyAction::FocusPrev
        | KeyAction::ToggleBranchesPopup
        | KeyAction::GitFetch
        | KeyAction::GitPull
        | KeyAction::GitPullDialog
        | KeyAction::GitRebaseDialog
        | KeyAction::GitPush
        | KeyAction::UpdateProject
        | KeyAction::ConfigureRemotes
        | KeyAction::SwitchRepository
        | KeyAction::CloneRepository
        // Stays visible on git < 2.17 so `?` documents the requirement;
        // running it explains instead of opening the modal.
        | KeyAction::Worktrees
        | KeyAction::ResolveConflicts
        | KeyAction::Palette
        | KeyAction::ToggleGlyphMode
        | KeyAction::CycleGraphRenderer
        | KeyAction::ResetPaneLayout => true,
        KeyAction::ResizePaneLeft | KeyAction::ResizePaneRight => state
            .active_splitter_for_axis(jbgit_core::SplitAxis::Horizontal)
            .is_some(),
        KeyAction::ResizePaneUp | KeyAction::ResizePaneDown => state
            .active_splitter_for_axis(jbgit_core::SplitAxis::Vertical)
            .is_some(),
        KeyAction::UpdateSubmodules => state
            .repo_snapshot
            .as_ref()
            .is_some_and(|s| !s.submodules.is_empty()),
        KeyAction::Unshallow => state
            .repo_snapshot
            .as_ref()
            .is_some_and(|s| s.is_shallow && s.default_remote().is_some()),
        KeyAction::LogLoadMore => {
            state.active_tab == WorkspaceTab::Log
                && !state.loading_more_commits
                && state
                    .repo_snapshot
                    .as_ref()
                    .is_some_and(|s| s.has_more_commits)
        }
        KeyAction::BisectGood
        | KeyAction::BisectBad
        | KeyAction::BisectSkip
        | KeyAction::BisectReset => state.is_bisecting(),
        KeyAction::CycleGpgSign
        | KeyAction::ToggleHooks
        | KeyAction::ToggleAllowEmpty
        | KeyAction::ToggleAuthor
        | KeyAction::StashAllChanges
        | KeyAction::ToggleCommitDiff => state.active_tab == WorkspaceTab::Commit,
        KeyAction::OngoingContinue | KeyAction::OngoingAbort => state.ongoing_kind().is_some(),
        KeyAction::OngoingSkip => state.ongoing_kind().is_some_and(|k| k.can_skip()),
        KeyAction::UndoLastCommit => {
            state.active_tab == WorkspaceTab::Commit
                && state
                    .repo_snapshot
                    .as_ref()
                    .is_some_and(|s| s.head_oid.is_some())
        }
        KeyAction::ToggleStageRowSelection => {
            state.active_tab == WorkspaceTab::Commit
                && state.focused_pane == PaneId::CommitChangesTree
        }
        KeyAction::ToggleBranchRowSelection => {
            state.active_tab == WorkspaceTab::Log && state.focused_pane == PaneId::LogBranchesTree
        }
        KeyAction::GitStatusProbe => {
            state.active_tab == WorkspaceTab::Console
                && state.focused_pane == PaneId::ConsoleCommandList
        }

        KeyAction::ToggleVisual
        | KeyAction::RollbackSelection
        | KeyAction::UndoRollback
        | KeyAction::SwitchDiffSide
        | KeyAction::ThreeWayInspector => {
            state.active_tab == WorkspaceTab::Commit
                && state.focused_pane == PaneId::CommitDiffPreview
                && !is_amend_diff(state)
        }
        KeyAction::ToggleStage | KeyAction::StageSelection | KeyAction::UnstageSelection => {
            state.active_tab == WorkspaceTab::Commit
                && (state.focused_pane == PaneId::CommitChangesTree
                    || (state.focused_pane == PaneId::CommitDiffPreview && !is_amend_diff(state)))
        }
        KeyAction::CycleDiffDock => {
            state.active_tab == WorkspaceTab::Log
                && is_diff_focused(state)
                && !is_log_diff_zoomed(state)
        }
        KeyAction::ZoomDiff => state.active_tab == WorkspaceTab::Log,
        KeyAction::PrevHunk
        | KeyAction::NextHunk
        | KeyAction::PrevFile
        | KeyAction::NextFile
        | KeyAction::ToggleSideBySide
        | KeyAction::CycleDiffContext
        | KeyAction::CycleDiffWhitespace
        | KeyAction::ToggleDiffSoftWrap
        | KeyAction::DiffSearch => is_diff_focused(state),
        KeyAction::DiffScrollLeft | KeyAction::DiffScrollRight => {
            is_diff_focused(state) && !is_stash_changes_dir_selected(state)
        }
        KeyAction::DiffSearchNext | KeyAction::DiffSearchPrev => is_diff_focused(state),

        KeyAction::PrevCommit
        | KeyAction::NextCommit
        | KeyAction::CopyFilePath
        | KeyAction::CopyFilePatch
        | KeyAction::CompareFileWithLocal => {
            state.active_tab == WorkspaceTab::Log
                && state.focused_pane == PaneId::LogChangesTree
                && !is_log_diff_zoomed(state)
        }
        KeyAction::Checkout => {
            state.active_tab == WorkspaceTab::Log
                && (state.focused_pane == PaneId::LogBranchesTree
                    || (state.focused_pane == PaneId::LogCommitTable
                        && cursor_matches_single_mark(state)))
        }
        KeyAction::CopyHash => {
            state.active_tab == WorkspaceTab::Log
                && (state.focused_pane == PaneId::LogCommitTable
                    || (state.focused_pane == PaneId::LogDetailsDiff
                        && !state.log_diff_is_visible()))
        }
        KeyAction::ToggleLogRowSelection
        | KeyAction::CopyCommitMessage
        | KeyAction::CopyRowSummary
        | KeyAction::Uncommit
        | KeyAction::Reword
        | KeyAction::DropCommit
        | KeyAction::CollapseLinearBranch
        | KeyAction::ExpandLinearBranch
        | KeyAction::NavLogBack
        | KeyAction::NavLogForward
        | KeyAction::LogSpeedSearch => {
            state.active_tab == WorkspaceTab::Log && state.focused_pane == PaneId::LogCommitTable
        }
        KeyAction::ToggleBranchCompareTreeDiff => {
            state.active_tab == WorkspaceTab::Log
                && state.focused_pane == PaneId::LogCommitTable
                && state.log.branch_compare.is_some()
        }
        KeyAction::ToggleOnlyAffectedChanges => {
            state.active_tab == WorkspaceTab::Log
                && matches!(
                    state.focused_pane,
                    PaneId::LogCommitTable | PaneId::LogChangesTree | PaneId::LogDetailsDiff
                )
        }
        KeyAction::SwapCompareDirection => {
            state.active_tab == WorkspaceTab::Log
                && (state.log.details.is_comparing_versions() || state.log.branch_compare.is_some())
        }
        KeyAction::CollapseAllLinearBranches | KeyAction::ExpandAllLinearBranches => {
            state.active_tab == WorkspaceTab::Log
        }
        KeyAction::ApplyPatch | KeyAction::ApplyPatchClipboard => {
            state.active_tab == WorkspaceTab::Commit
        }
        KeyAction::BrowseRevision => {
            state.active_tab == WorkspaceTab::Log && state.focused_pane == PaneId::LogCommitTable
        }
        KeyAction::ChooseParent => {
            state.active_tab == WorkspaceTab::Log
                && matches!(
                    state.focused_pane,
                    PaneId::LogCommitTable | PaneId::LogChangesTree | PaneId::LogDetailsDiff
                )
        }
        KeyAction::NewBranch => {
            state.active_tab != WorkspaceTab::Log
                || state.focused_pane != PaneId::LogCommitTable
                || cursor_matches_single_mark(state)
        }
        KeyAction::CompareOrDiff
        | KeyAction::CompareVersions
        | KeyAction::GotoRevision
        | KeyAction::FocusFilter
        | KeyAction::FilterBranch
        | KeyAction::FilterUser
        | KeyAction::FilterDate
        | KeyAction::FilterPaths
        | KeyAction::ClearLogFilters
        | KeyAction::ToggleNoMerges
        | KeyAction::ToggleLinearBek
        | KeyAction::ToggleBranchesPane => state.active_tab == WorkspaceTab::Log,
        KeyAction::OpenReflog => {
            state.active_tab == WorkspaceTab::Log
                && matches!(
                    state.focused_pane,
                    PaneId::LogCommitTable | PaneId::LogBranchesTree
                )
        }
        KeyAction::OpenPresentationMenu => {
            state.active_tab == WorkspaceTab::Log
                && (matches!(
                    state.focused_pane,
                    PaneId::LogCommitTable | PaneId::LogBranchesTree
                ) || (state.focused_pane == PaneId::LogDetailsDiff
                    && !state.log_diff_is_visible()))
        }
        KeyAction::MaximizeCommitMessage => {
            state.active_tab == WorkspaceTab::Log
                && (state.focused_pane == PaneId::LogCommitTable
                    || (state.focused_pane == PaneId::LogDetailsDiff
                        && !state.log_diff_is_visible()))
        }
        KeyAction::FileHistory => {
            (state.active_tab == WorkspaceTab::Log && state.focused_pane == PaneId::LogChangesTree)
                || (state.active_tab == WorkspaceTab::Commit
                    && state.focused_pane == PaneId::CommitChangesTree)
        }
        KeyAction::Annotate => {
            (state.active_tab == WorkspaceTab::Log
                && matches!(
                    state.focused_pane,
                    PaneId::LogChangesTree | PaneId::LogDetailsDiff
                ))
                || (state.active_tab == WorkspaceTab::Commit
                    && matches!(
                        state.focused_pane,
                        PaneId::CommitChangesTree | PaneId::CommitDiffPreview
                    ))
        }
        KeyAction::PageDownHalf | KeyAction::PageUpHalf => {
            state.active_tab == WorkspaceTab::Log
                || state.focused_pane == PaneId::ConsoleOutputDetail
        }

        KeyAction::BranchSearch
        | KeyAction::ToggleFavorite
        | KeyAction::RenameBranch
        | KeyAction::DeleteBranch
        | KeyAction::NavigateBranch => {
            state.active_tab == WorkspaceTab::Log && state.focused_pane == PaneId::LogBranchesTree
        }

        KeyAction::FocusCommitMsg => {
            state.active_tab == WorkspaceTab::Commit
                && matches!(
                    state.focused_pane,
                    PaneId::CommitChangesTree | PaneId::CommitDiffPreview
                )
        }
        KeyAction::SelectAll | KeyAction::DiscardChanges => {
            state.active_tab == WorkspaceTab::Commit
                && state.focused_pane == PaneId::CommitChangesTree
        }
        KeyAction::Commit
        | KeyAction::CommitAndPush
        | KeyAction::ToggleAmend
        | KeyAction::ToggleSignoff
        | KeyAction::CommitHistory => state.active_tab == WorkspaceTab::Commit,
        KeyAction::EditCommitMessageExternal => {
            state.active_tab == WorkspaceTab::Commit
                && state.focused_pane == PaneId::CommitMessageEditor
                && !state.stage_workbench.editing_author()
        }
        KeyAction::EditFile => {
            state.active_tab == WorkspaceTab::Commit
                && matches!(
                    state.focused_pane,
                    PaneId::CommitChangesTree | PaneId::CommitDiffPreview
                )
        }
        KeyAction::ToggleGroup => matches!(
            state.focused_pane,
            PaneId::CommitChangesTree | PaneId::LogChangesTree | PaneId::StashDiffPreview
        ),
        KeyAction::ChangesExpandAll | KeyAction::ChangesCollapseAll => matches!(
            state.focused_pane,
            PaneId::LogChangesTree | PaneId::StashDiffPreview | PaneId::CommitChangesTree
        ),
        KeyAction::StashNew
        | KeyAction::StashApply
        | KeyAction::StashPop
        | KeyAction::StashDrop
        | KeyAction::StashBranch
        | KeyAction::StashClear => {
            state.active_tab == WorkspaceTab::Stash && state.focused_pane == PaneId::StashList
        }

        KeyAction::CursorDown | KeyAction::CursorUp => {
            state.focused_pane != PaneId::CommitMessageEditor
        }
        KeyAction::GotoTop | KeyAction::GotoBottom => matches!(
            state.focused_pane,
            PaneId::LogBranchesTree
                | PaneId::LogCommitTable
                | PaneId::LogChangesTree
                | PaneId::LogDetailsDiff
                | PaneId::CommitChangesTree
                | PaneId::CommitDiffPreview
                | PaneId::StashList
                | PaneId::StashDiffPreview
                | PaneId::ConsoleCommandList
                | PaneId::ConsoleOutputDetail
        ),
        _ => false,
    }
}

fn diff_scroll_half_page(state: &AppState) -> isize {
    if is_log_diff_zoomed(state) {
        state.terminal_area.height.max(6) as isize / 2
    } else if state.focused_pane == PaneId::LogDetailsDiff {
        state.log.graph.last_viewport_h.max(4) as isize / 2
    } else {
        10
    }
}

fn pane_page_actions(state: &AppState, down: bool) -> Vec<Action> {
    let dir = if down { 1 } else { -1 };
    match state.focused_pane {
        PaneId::LogBranchesTree => vec![Action::ScrollBranches(10 * dir)],
        PaneId::LogCommitTable => vec![Action::LogPage { half: false, down }],
        PaneId::LogChangesTree => vec![Action::ChangesMove(ChangesHost::Log, 10 * dir)],
        PaneId::LogDetailsDiff if state.log_diff_is_visible() => {
            vec![Action::DiffScroll(
                DiffScope::Log,
                diff_scroll_half_page(state) * dir,
            )]
        }
        PaneId::LogDetailsDiff => vec![Action::ScrollDetails(10 * dir)],
        PaneId::CommitChangesTree => vec![Action::ScrollCommitStage(10 * dir)],
        PaneId::CommitDiffPreview => vec![Action::StageDiffMoveCursor(10 * dir)],
        PaneId::StashList => vec![Action::StashMove(10 * dir)],
        PaneId::StashDiffPreview => vec![Action::DiffScroll(DiffScope::Stash, 10 * dir)],
        PaneId::ConsoleCommandList => vec![Action::ScrollConsoleList(10 * dir)],
        PaneId::ConsoleOutputDetail => {
            vec![Action::ScrollConsoleOutput(state.console_page_step() * dir)]
        }
        PaneId::CommitMessageEditor => Vec::new(),
    }
}

fn confirm_pane_actions(state: &AppState) -> Vec<Action> {
    match state.focused_pane {
        PaneId::LogBranchesTree => vec![Action::BranchesApplyFilter],
        PaneId::LogCommitTable => {
            if state.log.graph.is_cursor_on_load_more()
                || (state.log.graph.visible_count() == 0
                    && state
                        .repo_snapshot
                        .as_ref()
                        .is_some_and(|s| s.has_more_commits))
            {
                vec![Action::LoadMoreCommits]
            } else if let Some(oid) = state
                .log
                .graph
                .cached
                .as_ref()
                .and_then(|c| c.visible.bek_merge_at_row(state.log.graph.selected_idx))
            {
                vec![Action::GraphExpandBekMerge(oid)]
            } else if state.log.details.many_changes_blocked.is_some() {
                vec![
                    Action::FocusPane(PaneId::LogChangesTree),
                    Action::ConfirmLoadManyChanges,
                ]
            } else {
                vec![Action::FocusPane(PaneId::LogChangesTree)]
            }
        }
        PaneId::LogChangesTree => {
            if state.log.details.many_changes_blocked.is_some() {
                return vec![Action::ConfirmLoadManyChanges];
            }
            let row = state
                .log
                .details
                .change_rows(&state.diff_caches)
                .get(state.log.details.changes.selected)
                .map(|r| (matches!(r.kind, ChangeRowKind::Dir { .. }), r.expanded));
            match row {
                Some((true, expanded)) => vec![Action::ChangesExpand(ChangesHost::Log, !expanded)],
                Some((false, _)) => {
                    let mut acts = Vec::new();
                    if !state.log.details.diff_preview {
                        acts.push(Action::ToggleDiffPreview);
                    }
                    acts.push(Action::FocusLogDiff);
                    acts
                }
                None => Vec::new(),
            }
        }
        PaneId::CommitChangesTree => {
            let sel = state.stage_workbench.selected_idx();
            match state.stage_workbench.selected_row() {
                Some(r) if r.is_container() => vec![Action::StageToggleRow(sel)],
                Some(_) => vec![Action::FocusPane(PaneId::CommitDiffPreview)],
                None => Vec::new(),
            }
        }
        PaneId::LogDetailsDiff if state.has_details_commit_links() => {
            vec![Action::OpenCommitLinks]
        }
        PaneId::StashList => vec![Action::FocusPane(PaneId::StashDiffPreview)],
        PaneId::ConsoleCommandList => vec![Action::FocusPane(PaneId::ConsoleOutputDetail)],
        _ => Vec::new(),
    }
}

fn cancel_pane_actions(state: &AppState) -> Vec<Action> {
    if is_log_diff_zoomed(state) {
        if state.log.details.diff.search.active {
            return vec![Action::DiffSearchClose(DiffScope::Log)];
        }
        return vec![Action::ZoomDiff(false)];
    }
    match state.focused_pane {
        PaneId::LogBranchesTree => vec![Action::BranchesEscape],
        PaneId::LogCommitTable => {
            if state.log.graph.has_multi_selection() {
                vec![Action::ClearLogMultiSelection]
            } else if state.log.branch_compare.is_some() {
                vec![Action::CloseBranchCompare]
            } else if state.log.filter.saved_before_dir_history.is_some() {
                vec![Action::RestorePreDirHistoryFilter]
            } else {
                Vec::new()
            }
        }
        PaneId::LogChangesTree => vec![Action::FocusPane(PaneId::LogCommitTable)],
        PaneId::LogDetailsDiff if state.log_diff_is_visible() => {
            if state.log.details.diff.search.active {
                vec![Action::DiffSearchClose(DiffScope::Log)]
            } else {
                vec![
                    Action::ToggleDiffPreview,
                    Action::FocusPane(PaneId::LogChangesTree),
                ]
            }
        }
        PaneId::LogDetailsDiff => vec![Action::FocusPane(PaneId::LogCommitTable)],
        PaneId::ConsoleOutputDetail => vec![Action::FocusPane(PaneId::ConsoleCommandList)],
        PaneId::CommitChangesTree if !state.stage_workbench.multi_selected().is_empty() => {
            vec![Action::StageClearMultiSelection]
        }
        PaneId::CommitDiffPreview => {
            if state.stage_workbench.diff_search().active {
                vec![Action::DiffSearchClose(DiffScope::Stage)]
            } else if state.stage_workbench.visual_anchor_row().is_some() {
                vec![Action::StageDiffToggleVisual]
            } else {
                vec![Action::FocusPane(PaneId::CommitChangesTree)]
            }
        }
        PaneId::StashDiffPreview => {
            if state.stash.diff().search.active {
                vec![Action::DiffSearchClose(DiffScope::Stash)]
            } else {
                vec![Action::FocusPane(PaneId::StashList)]
            }
        }
        _ => Vec::new(),
    }
}

pub fn execute_action(run: &KeyAction, state: &AppState) -> Option<Vec<Action>> {
    match run {
        KeyAction::Noop | KeyAction::Unknown(_) => Some(Vec::new()),

        // ── Global & structural ──
        KeyAction::Quit | KeyAction::ForceQuit => Some(vec![Action::Quit]),
        KeyAction::Confirm => Some(confirm_pane_actions(state)),
        KeyAction::Cancel => Some(cancel_pane_actions(state)),
        KeyAction::PageDown => Some(pane_page_actions(state, true)),
        KeyAction::PageUp => Some(pane_page_actions(state, false)),
        KeyAction::DiffPageDown => Some(if is_log_diff_zoomed(state) {
            vec![Action::DiffScroll(
                DiffScope::Log,
                diff_scroll_half_page(state),
            )]
        } else {
            vec![Action::DiffScroll(DiffScope::Stash, 10)]
        }),
        KeyAction::NavLeft | KeyAction::NavRight
            if state.focused_pane == PaneId::LogCommitTable =>
        {
            Some(
                log_table_neighbor(state, run)
                    .map(Action::FocusPane)
                    .into_iter()
                    .collect(),
            )
        }
        KeyAction::NavLeft => match state.focused_pane {
            PaneId::LogBranchesTree => Some(vec![Action::BranchesExpand(false)]),
            PaneId::LogChangesTree => Some(vec![Action::ChangesExpand(ChangesHost::Log, false)]),
            PaneId::CommitChangesTree => Some(vec![Action::StageExpand(false)]),
            PaneId::StashDiffPreview => {
                Some(vec![Action::ChangesExpand(ChangesHost::Stash, false)])
            }
            _ => Some(Vec::new()),
        },
        KeyAction::NavRight => match state.focused_pane {
            PaneId::LogBranchesTree => Some(vec![Action::BranchesExpand(true)]),
            PaneId::LogChangesTree => Some(vec![Action::ChangesExpand(ChangesHost::Log, true)]),
            PaneId::CommitChangesTree => Some(vec![Action::StageExpand(true)]),
            PaneId::StashList => Some(vec![Action::FocusPane(PaneId::StashDiffPreview)]),
            PaneId::StashDiffPreview => Some(vec![Action::ChangesExpand(ChangesHost::Stash, true)]),
            _ => Some(Vec::new()),
        },
        KeyAction::ExtendSelectionDown => match state.focused_pane {
            PaneId::LogBranchesTree => Some(vec![Action::BranchesExtendMulti(1)]),
            PaneId::LogCommitTable => Some(vec![Action::ExtendLogSelection(1)]),
            PaneId::CommitChangesTree => Some(vec![Action::StageExtendMulti(1)]),
            _ => Some(Vec::new()),
        },
        KeyAction::ExtendSelectionUp => match state.focused_pane {
            PaneId::LogBranchesTree => Some(vec![Action::BranchesExtendMulti(-1)]),
            PaneId::LogCommitTable => Some(vec![Action::ExtendLogSelection(-1)]),
            PaneId::CommitChangesTree => Some(vec![Action::StageExtendMulti(-1)]),
            _ => Some(Vec::new()),
        },
        KeyAction::CursorDownOnly => Some(vec![Action::MoveLogCursorOnly(1)]),
        KeyAction::CursorUpOnly => Some(vec![Action::MoveLogCursorOnly(-1)]),
        KeyAction::GotoParent => Some(vec![Action::GoToParentSmart]),
        KeyAction::GotoChild => Some(vec![Action::GoToChild]),
        KeyAction::GotoSecondParent => {
            let parents = state
                .log_commit_at(state.log.graph.selected_idx)
                .map_or(0, |c| c.parents.len());
            if parents > 2 {
                Some(vec![Action::OpenPopup {
                    kind: PopupKind::ChooseParent,
                    initial_query: String::new(),
                }])
            } else {
                Some(vec![Action::GoToParent(1)])
            }
        }
        KeyAction::DiffScrollLeftFast => {
            Some(vec![Action::DiffScrollHoriz(diff_scope(state), -16)])
        }
        KeyAction::DiffScrollRightFast => {
            Some(vec![Action::DiffScrollHoriz(diff_scope(state), 16)])
        }
        KeyAction::Help => Some(vec![Action::OpenPopup {
            kind: PopupKind::ShortcutsHelp,
            initial_query: String::new(),
        }]),
        KeyAction::ContextMenu => crate::input::keyboard_context_menu(state),
        KeyAction::Refresh => Some(vec![Action::RefreshAll]),
        KeyAction::TabCommit => Some(vec![Action::SwitchTab(WorkspaceTab::Commit)]),
        KeyAction::TabLog => Some(vec![Action::SwitchTab(WorkspaceTab::Log)]),
        KeyAction::TabBranches => Some(vec![
            Action::SwitchTab(WorkspaceTab::Log),
            Action::FocusPane(PaneId::LogBranchesTree),
        ]),
        KeyAction::TabStash => Some(vec![Action::SwitchTab(WorkspaceTab::Stash)]),
        KeyAction::TabConsole => Some(vec![Action::SwitchTab(WorkspaceTab::Console)]),
        KeyAction::FocusNext => Some(vec![Action::CycleFocus { reverse: false }]),
        KeyAction::FocusPrev => Some(vec![Action::CycleFocus { reverse: true }]),
        KeyAction::ToggleBranchesPopup => Some(vec![Action::OpenBranchesPopup {
            query: String::new(),
        }]),
        KeyAction::ToggleBranchesPane => Some(vec![Action::ToggleBranchesPane]),
        KeyAction::GitFetch => Some(vec![Action::RunGitOp(GitOp::Fetch)]),
        KeyAction::GitPull => {
            if let Err(msg) = state.require_no_ongoing() {
                return Some(vec![Action::Notice(msg)]);
            }
            if state
                .repo_snapshot
                .as_ref()
                .and_then(|s| s.head_branch.as_ref())
                .is_none()
            {
                return Some(vec![Action::Notice(
                    state.i18n.t("menu.log.detached_no_branch").to_string(),
                )]);
            }
            Some(vec![Action::RunGitOp(GitOp::Pull {
                options: jbgit_core::PullOptions::default(),
            })])
        }
        KeyAction::GitPullDialog => Some(vec![Action::PromptPull]),
        KeyAction::GitRebaseDialog => Some(vec![Action::PromptRebase { onto: None }]),
        KeyAction::SwitchRepository => Some(vec![Action::OpenRepoSwitcher]),
        KeyAction::CloneRepository => Some(vec![Action::OpenCloneRepo { base_dir: None }]),
        KeyAction::ApplyPatch => Some(notice_on_err(apply_patch_command(state, false))),
        KeyAction::ApplyPatchClipboard => Some(notice_on_err(apply_patch_command(state, true))),
        KeyAction::BrowseRevision => Some(notice_on_err(browse_revision_command(state))),
        KeyAction::CollapseLinearBranch => Some(notice_on_err(graph_collapse_selected(state))),
        KeyAction::ExpandLinearBranch => Some(notice_on_err(graph_expand_selected(state))),
        KeyAction::CollapseAllLinearBranches => Some(notice_on_err(graph_collapse_all(state))),
        KeyAction::ExpandAllLinearBranches => Some(notice_on_err(graph_expand_all(state))),
        KeyAction::NavLogBack => Some(vec![Action::NavLogBack]),
        KeyAction::NavLogForward => Some(vec![Action::NavLogForward]),
        KeyAction::ToggleBranchCompareTreeDiff => Some(vec![Action::ToggleBranchCompareTreeDiff]),
        KeyAction::ChangesExpandAll | KeyAction::ChangesCollapseAll => {
            let expand = matches!(run, KeyAction::ChangesExpandAll);
            match state.active_tab {
                WorkspaceTab::Commit => Some(vec![Action::StageExpandAll(expand)]),
                WorkspaceTab::Stash => {
                    Some(vec![Action::ChangesExpandAll(ChangesHost::Stash, expand)])
                }
                _ => Some(vec![Action::ChangesExpandAll(ChangesHost::Log, expand)]),
            }
        }
        KeyAction::EditCommitMessageExternal => Some(vec![Action::OpenExternalEditorMessage]),
        KeyAction::UpdateSubmodules => {
            if let Err(msg) = state.require_no_ongoing() {
                return Some(vec![Action::Notice(msg)]);
            }
            if state
                .repo_snapshot
                .as_ref()
                .is_none_or(|s| s.submodules.is_empty())
            {
                return Some(vec![Action::Notice(
                    state.i18n.t("toast.no_submodules").to_string(),
                )]);
            }
            Some(vec![Action::RunGitOp(GitOp::SubmoduleUpdate {
                path: None,
            })])
        }
        KeyAction::Unshallow => Some(vec![Action::PromptUnshallow]),
        KeyAction::LogLoadMore => Some(vec![Action::LoadMoreCommits]),
        KeyAction::BisectGood => Some(vec![Action::RunGitOp(GitOp::BisectMark {
            good: true,
            rev: None,
        })]),
        KeyAction::BisectBad => Some(vec![Action::RunGitOp(GitOp::BisectMark {
            good: false,
            rev: None,
        })]),
        KeyAction::BisectSkip => Some(vec![Action::RunGitOp(GitOp::BisectSkip)]),
        KeyAction::BisectReset => Some(vec![Action::RunGitOp(GitOp::BisectReset)]),
        KeyAction::CycleGpgSign => Some(vec![Action::CommitCycleGpgSign]),
        KeyAction::ToggleHooks => Some(vec![Action::CommitToggleRunHooks]),
        KeyAction::ToggleAllowEmpty => Some(vec![Action::CommitToggleAllowEmpty]),
        KeyAction::ToggleAuthor => Some(vec![Action::CommitToggleAuthorInput]),
        KeyAction::UndoLastCommit => Some(vec![Action::UndoLastCommit]),
        KeyAction::StashAllChanges => Some(vec![Action::StashAll]),
        KeyAction::ToggleCommitDiff => Some(vec![Action::StageToggleDiffCollapsed]),
        KeyAction::OngoingContinue => Some(crate::input::menus::ongoing_button_actions(
            state,
            crate::hit_test::OngoingButton::Continue,
        )),
        KeyAction::OngoingSkip => Some(crate::input::menus::ongoing_button_actions(
            state,
            crate::hit_test::OngoingButton::Skip,
        )),
        KeyAction::OngoingAbort => Some(crate::input::menus::ongoing_button_actions(
            state,
            crate::hit_test::OngoingButton::Abort,
        )),
        KeyAction::ResizePaneLeft => Some(vec![Action::AdjustSplitter {
            axis: jbgit_core::SplitAxis::Horizontal,
            delta: -crate::input::keyboard::SPLITTER_H_STEP,
        }]),
        KeyAction::ResizePaneRight => Some(vec![Action::AdjustSplitter {
            axis: jbgit_core::SplitAxis::Horizontal,
            delta: crate::input::keyboard::SPLITTER_H_STEP,
        }]),
        KeyAction::ResizePaneUp => Some(vec![Action::AdjustSplitter {
            axis: jbgit_core::SplitAxis::Vertical,
            delta: -crate::input::keyboard::SPLITTER_V_STEP,
        }]),
        KeyAction::ResizePaneDown => Some(vec![Action::AdjustSplitter {
            axis: jbgit_core::SplitAxis::Vertical,
            delta: crate::input::keyboard::SPLITTER_V_STEP,
        }]),
        KeyAction::ResetPaneLayout => Some(vec![Action::ResetViewSplitters]),
        KeyAction::Worktrees => Some(if !crate::worktrees_view::worktrees_supported(state) {
            vec![crate::worktrees_view::unsupported_notice(state)]
        } else if state.repo_snapshot.is_some() {
            vec![Action::OpenWorktrees]
        } else {
            vec![Action::Notice(state.i18n.t("toast.repo_not_loaded").into())]
        }),
        KeyAction::ResolveConflicts => Some(vec![Action::OngoingResolve]),
        KeyAction::ConfigureRemotes => Some(if state.repo_snapshot.is_some() {
            vec![Action::OpenRemotes]
        } else {
            vec![Action::Notice(state.i18n.t("toast.repo_not_loaded").into())]
        }),
        KeyAction::UpdateProject => Some(match state.update_project_blocker() {
            Some(msg) => vec![Action::Notice(msg)],
            None if state.needs_upstream_picker_for_update() => {
                vec![Action::PromptUpdateProject]
            }
            None => vec![Action::RunGitOp(
                state.update_project_op(state.configured_update_mode(), false),
            )],
        }),
        KeyAction::GitPush => Some(vec![Action::PromptPushCurrentBranch]),
        KeyAction::Palette => Some(vec![Action::OpenPopup {
            kind: PopupKind::PalettePreview,
            initial_query: String::new(),
        }]),
        KeyAction::ToggleGlyphMode => Some(vec![Action::ToggleGlyphMode]),
        KeyAction::CycleGraphRenderer => Some(vec![Action::CycleGraphRenderer]),
        KeyAction::GitStatusProbe => Some(vec![git_status_probe_action()]),
        KeyAction::GotoRevision => Some(vec![Action::OpenPopup {
            kind: PopupKind::GoToRevision,
            initial_query: String::new(),
        }]),

        // ── Navigation ──
        KeyAction::CursorDown if is_log_diff_zoomed(state) => {
            Some(vec![Action::DiffScroll(DiffScope::Log, 1)])
        }
        KeyAction::CursorDown => match state.focused_pane {
            PaneId::LogBranchesTree => Some(vec![Action::ScrollBranches(1)]),
            PaneId::LogCommitTable => Some(vec![Action::ScrollLog(1)]),
            PaneId::LogChangesTree => Some(vec![Action::ChangesMove(ChangesHost::Log, 1)]),
            PaneId::LogDetailsDiff if state.log_diff_is_visible() => {
                Some(vec![Action::DiffScroll(DiffScope::Log, 1)])
            }
            PaneId::LogDetailsDiff => Some(vec![Action::ScrollDetails(1)]),
            PaneId::CommitChangesTree => Some(vec![Action::ScrollCommitStage(1)]),
            PaneId::CommitDiffPreview => Some(vec![Action::StageDiffMoveCursor(1)]),
            PaneId::StashList => Some(vec![Action::StashMove(1)]),
            PaneId::StashDiffPreview => Some(vec![Action::ChangesMove(ChangesHost::Stash, 1)]),
            PaneId::ConsoleCommandList => Some(vec![Action::ScrollConsoleList(1)]),
            PaneId::ConsoleOutputDetail => Some(vec![Action::ScrollConsoleOutput(1)]),
            PaneId::CommitMessageEditor => None,
        },
        KeyAction::CursorUp if is_log_diff_zoomed(state) => {
            Some(vec![Action::DiffScroll(DiffScope::Log, -1)])
        }
        KeyAction::CursorUp => match state.focused_pane {
            PaneId::LogBranchesTree => Some(vec![Action::ScrollBranches(-1)]),
            PaneId::LogCommitTable => Some(vec![Action::ScrollLog(-1)]),
            PaneId::LogChangesTree => Some(vec![Action::ChangesMove(ChangesHost::Log, -1)]),
            PaneId::LogDetailsDiff if state.log_diff_is_visible() => {
                Some(vec![Action::DiffScroll(DiffScope::Log, -1)])
            }
            PaneId::LogDetailsDiff => Some(vec![Action::ScrollDetails(-1)]),
            PaneId::CommitChangesTree => Some(vec![Action::ScrollCommitStage(-1)]),
            PaneId::CommitDiffPreview => Some(vec![Action::StageDiffMoveCursor(-1)]),
            PaneId::StashList => Some(vec![Action::StashMove(-1)]),
            PaneId::StashDiffPreview => Some(vec![Action::ChangesMove(ChangesHost::Stash, -1)]),
            PaneId::ConsoleCommandList => Some(vec![Action::ScrollConsoleList(-1)]),
            PaneId::ConsoleOutputDetail => Some(vec![Action::ScrollConsoleOutput(-1)]),
            PaneId::CommitMessageEditor => None,
        },
        KeyAction::GotoTop if is_log_diff_zoomed(state) => {
            Some(vec![Action::DiffScroll(DiffScope::Log, SCROLL_GOTO_TOP)])
        }
        KeyAction::GotoTop => match state.focused_pane {
            PaneId::LogBranchesTree => Some(vec![Action::SelectBranchRow(0)]),
            PaneId::LogChangesTree => Some(vec![Action::ChangesSelect(ChangesHost::Log, 0)]),
            PaneId::LogDetailsDiff if state.log_diff_is_visible() => {
                Some(vec![Action::DiffScroll(DiffScope::Log, SCROLL_GOTO_TOP)])
            }
            PaneId::LogDetailsDiff => Some(vec![Action::ScrollDetails(SCROLL_GOTO_TOP)]),
            PaneId::CommitChangesTree => Some(vec![Action::SelectCommitStageRow(0)]),
            PaneId::CommitDiffPreview => Some(vec![Action::StageDiffMoveCursor(SCROLL_GOTO_TOP)]),
            PaneId::StashList => Some(vec![Action::StashSelect(0)]),
            PaneId::StashDiffPreview => Some(vec![Action::ChangesSelect(ChangesHost::Stash, 0)]),
            PaneId::ConsoleCommandList => Some(vec![Action::SelectConsoleRow(0)]),
            PaneId::ConsoleOutputDetail => Some(vec![Action::ScrollConsoleOutput(SCROLL_GOTO_TOP)]),
            _ => Some(vec![Action::LogEdge { bottom: false }]),
        },
        KeyAction::GotoBottom if is_log_diff_zoomed(state) => {
            Some(vec![Action::DiffScroll(DiffScope::Log, SCROLL_GOTO_BOTTOM)])
        }
        KeyAction::GotoBottom => match state.focused_pane {
            PaneId::LogBranchesTree => Some(vec![Action::SelectBranchRow(usize::MAX)]),
            PaneId::LogChangesTree => {
                Some(vec![Action::ChangesSelect(ChangesHost::Log, usize::MAX)])
            }
            PaneId::LogDetailsDiff if state.log_diff_is_visible() => {
                Some(vec![Action::DiffScroll(DiffScope::Log, SCROLL_GOTO_BOTTOM)])
            }
            PaneId::LogDetailsDiff => Some(vec![Action::ScrollDetails(SCROLL_GOTO_BOTTOM)]),
            PaneId::CommitChangesTree => Some(vec![Action::SelectCommitStageRow(usize::MAX)]),
            PaneId::CommitDiffPreview => {
                Some(vec![Action::StageDiffMoveCursor(SCROLL_GOTO_BOTTOM)])
            }
            PaneId::StashList => Some(vec![Action::StashSelect(usize::MAX)]),
            PaneId::StashDiffPreview => {
                Some(vec![Action::ChangesSelect(ChangesHost::Stash, usize::MAX)])
            }
            PaneId::ConsoleCommandList => Some(vec![Action::SelectConsoleRow(usize::MAX)]),
            PaneId::ConsoleOutputDetail => {
                Some(vec![Action::ScrollConsoleOutput(SCROLL_GOTO_BOTTOM)])
            }
            _ => Some(vec![Action::LogEdge { bottom: true }]),
        },
        KeyAction::PageDownHalf => {
            if state.focused_pane == PaneId::ConsoleOutputDetail {
                Some(vec![Action::ScrollConsoleOutput(
                    state.console_half_page_step(),
                )])
            } else {
                Some(vec![Action::LogPage {
                    half: true,
                    down: true,
                }])
            }
        }
        KeyAction::PageUpHalf => {
            if state.focused_pane == PaneId::ConsoleOutputDetail {
                Some(vec![Action::ScrollConsoleOutput(
                    -state.console_half_page_step(),
                )])
            } else {
                Some(vec![Action::LogPage {
                    half: true,
                    down: false,
                }])
            }
        }

        // ── Log ──
        KeyAction::CompareOrDiff | KeyAction::CompareVersions => {
            let oids = state.selected_commits_oldest_first();
            if let [base, target] = oids.as_slice() {
                Some(vec![Action::CompareVersions {
                    base: *base,
                    target: *target,
                }])
            } else {
                Some(vec![Action::ToggleDiffPreview])
            }
        }
        KeyAction::SwapCompareDirection => Some(vec![Action::SwapCompareDirection]),
        KeyAction::ToggleLogRowSelection => Some(vec![Action::ToggleLogRowSelection]),
        KeyAction::ToggleOnlyAffectedChanges => Some(vec![Action::TogglePresentation(
            crate::log_view::PresentationToggle::ShowOnlyAffectedChanges,
        )]),
        KeyAction::ToggleNoMerges => Some(vec![Action::ToggleNoMergesFilter]),
        KeyAction::ToggleLinearBek => Some(vec![Action::TogglePresentation(
            crate::log_view::PresentationToggle::LinearBek,
        )]),
        KeyAction::LogSpeedSearch => Some(vec![Action::LogSpeedSearchOpen]),
        KeyAction::MaximizeCommitMessage => Some(vec![Action::OpenCommitMessageModal]),
        KeyAction::OpenReflog => {
            let ref_name = if state.focused_pane == PaneId::LogBranchesTree
                && let Some(node) = state.log.branches.selected_node()
                && let BranchNodeKind::Leaf(RefKind::LocalBranch) = node.kind
                && let Some(name) = node.ref_name.as_deref()
            {
                name.to_string()
            } else {
                "HEAD".to_string()
            };
            Some(vec![Action::OpenReflog(ref_name)])
        }
        KeyAction::CopyHash => {
            let oids = state.selected_commits_oldest_first();
            if oids.is_empty() {
                Some(Vec::new())
            } else {
                let text = oids
                    .iter()
                    .rev()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                Some(vec![Action::CopyText(text)])
            }
        }
        KeyAction::CopyCommitMessage => Some(notice_on_err(commit_copy_message(state))),
        KeyAction::CopyRowSummary => Some(notice_on_err(commit_copy_row_summary(state))),
        KeyAction::PrevCommit => Some(vec![Action::LogStepCommit(-1)]),
        KeyAction::NextCommit => Some(vec![Action::LogStepCommit(1)]),
        KeyAction::CopyFilePath => {
            let Some((row_path, _, _)) = selected_log_change(state) else {
                return Some(Vec::new());
            };
            Some(vec![Action::CopyText(row_path)])
        }
        KeyAction::CopyFilePatch => {
            let Some((row_path, is_file, single_oid)) = selected_log_change(state) else {
                return Some(Vec::new());
            };
            if !is_file {
                return Some(Vec::new());
            }
            let Some(oid) = single_oid else {
                return Some(vec![Action::Notice(
                    state
                        .i18n
                        .t("menu.log_change.need_single_commit")
                        .to_string(),
                )]);
            };
            Some(op(GitOp::PatchToClipboard {
                source: jbgit_core::PatchSource::CommitFile {
                    oid,
                    path: row_path,
                },
                reverse: false,
            }))
        }
        KeyAction::CompareFileWithLocal => {
            let Some((row_path, is_file, single_oid)) = selected_log_change(state) else {
                return Some(Vec::new());
            };
            if !is_file {
                return Some(Vec::new());
            }
            let Some(target) = single_oid else {
                return Some(vec![Action::Notice(
                    state
                        .i18n
                        .t("menu.log_change.need_single_commit")
                        .to_string(),
                )]);
            };
            Some(vec![Action::CompareFileWithLocal {
                target,
                path: row_path,
            }])
        }
        KeyAction::Checkout => {
            if state.focused_pane == PaneId::LogBranchesTree {
                selected_branch_command(state, &KeyAction::Checkout)
            } else {
                Some(notice_on_err(commit_checkout(state)))
            }
        }
        KeyAction::NewBranch => {
            if state.active_tab == WorkspaceTab::Log
                && state.focused_pane == PaneId::LogBranchesTree
                && let Some(node) = state.log.branches.selected_node()
                && let BranchNodeKind::Leaf(kind) = node.kind
                && let Some(name) = node.ref_name.as_deref()
            {
                let existing = local_names(state);
                let default = if kind == RefKind::RemoteBranch {
                    name.split_once('/').map_or("", |(_, s)| s)
                } else {
                    ""
                };
                return Some(vec![Action::OpenDialog(Box::new(
                    crate::dialogs::new_branch_dialog(name, name, existing, default, &state.i18n),
                ))]);
            }
            if state.active_tab == WorkspaceTab::Log && state.focused_pane == PaneId::LogCommitTable
            {
                if let Err(reason) = require_marked_cursor(state) {
                    return Some(vec![Action::Notice(reason)]);
                }
                if let Some(commit) = state.log_commit_at(state.log.graph.selected_idx) {
                    let oid_str = commit.oid.to_string();
                    let short = commit.oid.short();
                    let existing = local_names(state);
                    return Some(vec![Action::OpenDialog(Box::new(
                        crate::dialogs::new_branch_dialog(
                            &oid_str,
                            &short,
                            existing,
                            "",
                            &state.i18n,
                        ),
                    ))]);
                }
            }
            Some(vec![Action::OpenDialog(Box::new(
                crate::dialogs::new_branch_from_head_dialog(
                    state.repo_snapshot.as_deref(),
                    &state.i18n,
                ),
            ))])
        }
        KeyAction::ChooseParent => {
            if is_log_diff_zoomed(state)
                || matches!(
                    state.focused_pane,
                    PaneId::LogChangesTree | PaneId::LogDetailsDiff
                )
            {
                Some(vec![Action::SwitchMergeParent])
            } else {
                let parents = state
                    .log_commit_at(state.log.graph.selected_idx)
                    .map_or(0, |c| c.parents.len());
                if parents >= 2 {
                    Some(vec![Action::OpenPopup {
                        kind: PopupKind::ChooseParent,
                        initial_query: String::new(),
                    }])
                } else {
                    Some(vec![Action::GoToParent(0)])
                }
            }
        }
        KeyAction::FocusFilter => Some(vec![Action::FocusFilterText]),
        KeyAction::FilterBranch => {
            Some(vec![state.open_filter_editor_action(
                crate::log_view::FilterField::Branch,
            )])
        }
        KeyAction::FilterUser => {
            Some(vec![state.open_filter_editor_action(
                crate::log_view::FilterField::User,
            )])
        }
        KeyAction::FilterDate => {
            Some(vec![state.open_filter_editor_action(
                crate::log_view::FilterField::Date,
            )])
        }
        KeyAction::FilterPaths => {
            Some(vec![state.open_filter_editor_action(
                crate::log_view::FilterField::Paths,
            )])
        }
        KeyAction::ClearLogFilters => Some(vec![Action::ClearAllFilters]),
        KeyAction::OpenPresentationMenu => Some(vec![state.open_presentation_menu_action()]),
        KeyAction::ToggleStageRowSelection => {
            let idx = state.stage_workbench.selected_idx();
            Some(vec![Action::StageToggleMulti(idx)])
        }
        KeyAction::ToggleBranchRowSelection => {
            let idx = state.log.branches.selected;
            Some(vec![Action::BranchesToggleMulti(idx)])
        }
        KeyAction::FileHistory => {
            if state.active_tab == WorkspaceTab::Log && state.focused_pane == PaneId::LogChangesTree
            {
                let rows = state.log.details.change_rows(&state.diff_caches);
                let Some(row) = rows.get(state.log.details.changes.selected) else {
                    return Some(Vec::new());
                };
                match row.kind {
                    ChangeRowKind::File { change_idx } => {
                        let bundle = state.log.details.current_bundle(&state.diff_caches)?;
                        let change = bundle.changes.get(change_idx)?;
                        let start_oid = (bundle.key.mode == DetailsMode::Commits
                            && bundle.key.oids.len() == 1)
                            .then(|| bundle.key.oids[0]);
                        Some(vec![Action::OpenFileHistory {
                            path: change.path.clone(),
                            start_oid,
                            follow_renames: true,
                            line_range: None,
                        }])
                    }
                    ChangeRowKind::Dir { .. } => {
                        Some(vec![Action::ShowDirectoryHistory(row.key.clone())])
                    }
                }
            } else if state.active_tab == WorkspaceTab::Commit
                && state.focused_pane == PaneId::CommitChangesTree
            {
                let idx = state.stage_workbench.selected_idx();
                let group = state
                    .stage_workbench
                    .rows()
                    .get(idx)
                    .map(|r| r.group_kind());
                let Some(entry) = state.stage_entry_at(idx) else {
                    return Some(Vec::new());
                };
                let untracked = group == Some(jbgit_core::StageNodeKind::Untracked)
                    || entry.kind == FileStatusKind::Untracked;
                let ignored = group == Some(jbgit_core::StageNodeKind::Ignored)
                    || entry.kind == FileStatusKind::Ignored;
                if untracked || ignored {
                    Some(vec![Action::Notice(
                        state.i18n.t("menu.stage.only_tracked_history").to_string(),
                    )])
                } else {
                    Some(vec![Action::OpenFileHistory {
                        path: entry.path,
                        start_oid: None,
                        follow_renames: true,
                        line_range: None,
                    }])
                }
            } else {
                Some(Vec::new())
            }
        }
        KeyAction::Annotate => annotate_selected_file(state),
        KeyAction::Uncommit => Some(notice_on_err(commit_uncommit(state))),
        KeyAction::Reword => Some(notice_on_err(commit_reword(state))),
        KeyAction::DropCommit => {
            let oids = state.selected_commits_oldest_first();
            Some(notice_on_err(commit_drop(state, &oids)))
        }

        // ── Branch ──
        KeyAction::BranchSearch => Some(vec![Action::BranchesSearchStart]),
        KeyAction::ToggleFavorite => Some(vec![Action::BranchesToggleFavorite]),
        KeyAction::RenameBranch => selected_branch_command(state, &KeyAction::RenameBranch),
        KeyAction::DeleteBranch => selected_branch_command(state, &KeyAction::DeleteBranch),
        KeyAction::NavigateBranch => Some(vec![Action::BranchesNavigate]),

        // ── Commit workbench ──
        KeyAction::FocusCommitMsg => Some(vec![Action::FocusPane(PaneId::CommitMessageEditor)]),
        KeyAction::ToggleStage => {
            if state.focused_pane == PaneId::CommitDiffPreview {
                if is_amend_diff(state) {
                    Some(Vec::new())
                } else if state
                    .stage_workbench
                    .current_diff_key()
                    .is_some_and(|k| k.side == StageDiffSide::Staged)
                {
                    Some(vec![Action::StageDiffUnstageSelection])
                } else {
                    Some(vec![Action::StageDiffStageSelection])
                }
            } else {
                let sel = state.stage_workbench.selected_idx();
                let row = state.stage_workbench.selected_row();
                match row {
                    Some(r) if r.group_kind().can_stage() => {
                        Some(vec![Action::StageActionSelected])
                    }
                    Some(r) if r.group_kind().can_unstage() => {
                        Some(vec![Action::UnstageActionSelected])
                    }
                    Some(r) if r.is_container() => Some(vec![Action::StageToggleRow(sel)]),
                    _ => Some(Vec::new()),
                }
            }
        }
        KeyAction::StageSelection => {
            if state.focused_pane == PaneId::CommitDiffPreview {
                if is_amend_diff(state) {
                    Some(Vec::new())
                } else {
                    Some(vec![Action::StageDiffStageSelection])
                }
            } else {
                Some(vec![Action::StageActionSelected])
            }
        }
        KeyAction::UnstageSelection => {
            if state.focused_pane == PaneId::CommitDiffPreview {
                if is_amend_diff(state) {
                    Some(Vec::new())
                } else {
                    Some(vec![Action::StageDiffUnstageSelection])
                }
            } else {
                Some(vec![Action::UnstageActionSelected])
            }
        }
        KeyAction::Commit => Some(vec![Action::SubmitCommit { and_push: false }]),
        KeyAction::CommitAndPush => Some(vec![Action::SubmitCommit { and_push: true }]),
        KeyAction::ToggleAmend => Some(vec![Action::CommitToggleAmend]),
        KeyAction::ToggleSignoff => Some(vec![Action::CommitToggleSignoff]),
        KeyAction::CommitHistory => Some(vec![Action::OpenPopup {
            kind: PopupKind::CommitHistory,
            initial_query: String::new(),
        }]),
        KeyAction::SelectAll => Some(vec![Action::StageSelectAll]),
        KeyAction::DiscardChanges => Some(vec![Action::DiscardPromptSelected]),
        KeyAction::ToggleGroup => match state.active_tab {
            WorkspaceTab::Commit => Some(vec![Action::StageToggleGroupByDir]),
            WorkspaceTab::Stash => Some(vec![Action::ChangesToggleGroupByDir(ChangesHost::Stash)]),
            _ => Some(vec![Action::ChangesToggleGroupByDir(ChangesHost::Log)]),
        },
        KeyAction::EditFile => Some(vec![Action::OpenExternalEditorFile(None)]),

        // ── Commit Diff (read-only when AmendCommit) ──
        KeyAction::ToggleVisual
        | KeyAction::RollbackSelection
        | KeyAction::UndoRollback
        | KeyAction::SwitchDiffSide
        | KeyAction::ThreeWayInspector => {
            if is_amend_diff(state) {
                return Some(Vec::new());
            }
            match run {
                KeyAction::ToggleVisual => Some(vec![Action::StageDiffToggleVisual]),
                KeyAction::RollbackSelection => Some(vec![Action::StageDiffRollbackSelection]),
                KeyAction::UndoRollback => Some(vec![Action::StageDiffUndoRollback]),
                KeyAction::SwitchDiffSide => Some(vec![Action::StageDiffSwitchSide]),
                KeyAction::ThreeWayInspector => Some(vec![Action::OpenThreeWayInspector {
                    row_idx: None,
                    range_idx: None,
                }]),
                _ => unreachable!(),
            }
        }

        // ── Diff (shared across Log / Commit / Stash) ──
        KeyAction::PrevHunk => Some(vec![Action::DiffJumpHunk(diff_scope(state), -1)]),
        KeyAction::NextHunk => Some(vec![Action::DiffJumpHunk(diff_scope(state), 1)]),
        KeyAction::PrevFile => Some(vec![Action::DiffNextFile(diff_scope(state), -1)]),
        KeyAction::NextFile => Some(vec![Action::DiffNextFile(diff_scope(state), 1)]),
        KeyAction::ToggleSideBySide => Some(vec![Action::DiffToggleSideBySide(diff_scope(state))]),
        KeyAction::CycleDiffContext => Some(vec![Action::DiffCycleContext(diff_scope(state))]),
        KeyAction::CycleDiffWhitespace => {
            Some(vec![Action::DiffCycleWhitespace(diff_scope(state))])
        }
        KeyAction::ToggleDiffSoftWrap => Some(vec![Action::DiffToggleSoftWrap(diff_scope(state))]),
        KeyAction::DiffScrollLeft => Some(vec![Action::DiffScrollHoriz(
            diff_scope(state),
            -crate::diff_session::DIFF_HORIZ_SCROLL_STEP,
        )]),
        KeyAction::DiffScrollRight => Some(vec![Action::DiffScrollHoriz(
            diff_scope(state),
            crate::diff_session::DIFF_HORIZ_SCROLL_STEP,
        )]),
        KeyAction::DiffSearch => Some(vec![Action::DiffSearchOpen(diff_scope(state))]),
        KeyAction::DiffSearchNext => {
            if !is_diff_search_active(state) {
                return Some(Vec::new());
            }
            Some(vec![Action::DiffSearchJump {
                scope: diff_scope(state),
                delta: 1,
                wrap: true,
            }])
        }
        KeyAction::DiffSearchPrev => {
            if !is_diff_search_active(state) {
                return Some(Vec::new());
            }
            Some(vec![Action::DiffSearchJump {
                scope: diff_scope(state),
                delta: -1,
                wrap: true,
            }])
        }
        KeyAction::CycleDiffDock => Some(vec![Action::DiffCycleDock]),
        KeyAction::ZoomDiff => Some(vec![Action::ZoomDiff(!state.log.details.diff.zoomed)]),

        // ── Stash ──
        KeyAction::StashNew => Some(crate::menus::stash_button_actions(state, StashButton::New)),
        KeyAction::StashApply => Some(crate::menus::stash_button_actions(
            state,
            StashButton::Apply,
        )),
        KeyAction::StashPop => Some(crate::menus::stash_button_actions(state, StashButton::Pop)),
        KeyAction::StashDrop => Some(crate::menus::stash_button_actions(state, StashButton::Drop)),
        KeyAction::StashBranch => Some(crate::menus::stash_button_actions(
            state,
            StashButton::Branch,
        )),
        KeyAction::StashClear => Some(crate::menus::stash_button_actions(
            state,
            StashButton::Clear,
        )),
        _ => None,
    }
}

fn op(o: GitOp) -> Vec<Action> {
    vec![Action::RunGitOp(o)]
}

fn selected_log_change(state: &AppState) -> Option<(String, bool, Option<Oid>)> {
    let bundle = state.log.details.current_bundle(&state.diff_caches)?;
    let rows = state.log.details.change_rows(&state.diff_caches);
    let row = rows.get(state.log.details.changes.selected)?;
    let file_change = match row.kind {
        ChangeRowKind::File { change_idx } => bundle.changes.get(change_idx),
        ChangeRowKind::Dir { .. } => None,
    };
    let is_file = file_change.is_some();
    let row_path = file_change.map_or_else(|| row.key.clone(), |c| c.path.clone());
    let single_oid = (bundle.key.mode == DetailsMode::Commits && bundle.key.oids.len() == 1)
        .then(|| bundle.key.oids[0]);
    Some((row_path, is_file, single_oid))
}

/// Copies the full commit message (subject + body) of selected Log commit(s).
pub fn commit_copy_message(state: &AppState) -> CommandResult {
    let Some(snap) = state.repo_snapshot.as_deref() else {
        return Err(state.i18n.t("toast.repo_not_loaded").to_string());
    };
    let oids = state.selected_commits_oldest_first();
    if oids.is_empty() {
        return Err(state.i18n.t("menu.log.drop_no_selection").to_string());
    }
    let bundle = state.log.details.current_bundle(&state.diff_caches);
    let mut parts = Vec::with_capacity(oids.len());
    for oid in oids.iter().rev() {
        let from_details = bundle
            .and_then(|b| b.details.iter().find(|d| d.oid == *oid))
            .map(|d| d.message.trim_end_matches(['\r', '\n']).to_string())
            .filter(|m| !m.is_empty());
        if let Some(msg) = from_details {
            parts.push(msg);
        } else if let Some(c) = snap.commit(oid) {
            parts.push(c.full_message());
        }
    }
    if parts.is_empty() {
        return Err(state.i18n.t("toast.repo_not_loaded").to_string());
    }
    Ok(vec![Action::CopyText(parts.join("\n\n"))])
}

/// Copies one-line `hash subject — author (date)` summaries for selected Log commit(s).
pub fn commit_copy_row_summary(state: &AppState) -> CommandResult {
    let Some(snap) = state.repo_snapshot.as_deref() else {
        return Err(state.i18n.t("toast.repo_not_loaded").to_string());
    };
    let oids = state.selected_commits_oldest_first();
    if oids.is_empty() {
        return Err(state.i18n.t("menu.log.drop_no_selection").to_string());
    }
    let mut lines = Vec::with_capacity(oids.len());
    for oid in oids.iter().rev() {
        if let Some(c) = snap.commit(oid) {
            let date = crate::log_view::format_absolute_time(c.timestamp, true);
            lines.push(format!(
                "{} {} — {} ({})",
                c.oid.short(),
                c.subject,
                c.author_name,
                date
            ));
        }
    }
    if lines.is_empty() {
        return Err(state.i18n.t("toast.repo_not_loaded").to_string());
    }
    Ok(vec![Action::CopyText(lines.join("\n"))])
}

fn dialog(d: Dialog) -> Vec<Action> {
    vec![Action::OpenDialog(Box::new(d))]
}

fn local_names(state: &AppState) -> Vec<String> {
    state
        .repo_snapshot
        .as_ref()
        .map(|s| {
            s.local_branch_names()
                .iter()
                .map(|n| n.to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn menu_active_scopes(state: &AppState) -> Vec<KeymapScope> {
    if state
        .modal_stack
        .iter()
        .any(|m| matches!(m, crate::app::ModalLayer::BranchesPopup { .. }))
    {
        vec![KeymapScope::Branch, KeymapScope::Global]
    } else {
        super::actions::scopes_for_context(state)
    }
}

/// Shadowing-aware shortcut lookup for menus and toolbars.
///
/// Checks active scopes (with `preferred_scopes` appended so menu items opened
/// from a pane still show their pane shortcut unless shadowed by a higher-priority
/// active scope or overridden to `noop`).
pub fn shortcut_for_action(
    state: &AppState,
    preferred_scopes: &[KeymapScope],
    action: &KeyAction,
) -> Option<String> {
    let mut scopes = menu_active_scopes(state);
    for &s in preferred_scopes {
        if !scopes.contains(&s) {
            if let Some(global_idx) = scopes.iter().position(|&x| x == KeymapScope::Global) {
                scopes.insert(global_idx, s);
            } else {
                scopes.push(s);
            }
        }
    }
    resolve_action_shortcut(state, &scopes, action)
}

/// Shadowing-aware multi-key display string (e.g. `"d / Delete"`) for destructive
/// menu entries, omitting any binding shadowed by a higher-priority scope or `noop`.
pub fn all_shortcuts_for_action(
    state: &AppState,
    preferred_scopes: &[KeymapScope],
    action: &KeyAction,
) -> Option<String> {
    let active = menu_active_scopes(state);
    let all =
        super::resolve::resolve_all_action_shortcuts(state, &active, preferred_scopes, action);
    if all.is_empty() {
        None
    } else {
        Some(all.join(" / "))
    }
}

fn notice_on_err(result: CommandResult) -> Vec<Action> {
    match result {
        Ok(actions) => actions,
        Err(msg) if msg.is_empty() => Vec::new(),
        Err(msg) => vec![Action::Notice(msg)],
    }
}

/// `Apply Patch…` (path prompt) / `Apply Patch from Clipboard`.
pub fn apply_patch_command(state: &AppState, clipboard: bool) -> CommandResult {
    if state.repo_snapshot.is_none() {
        return Err(state.i18n.t("toast.repo_not_loaded").to_string());
    }
    state.require_no_ongoing()?;
    Ok(if clipboard {
        vec![Action::OpenApplyPatch(jbgit_core::PatchInput::Clipboard)]
    } else {
        vec![Action::OpenDialog(Box::new(
            crate::dialogs::apply_patch_file_dialog(state),
        ))]
    })
}

/// `Browse Repository at Revision` for the selected (single) Log commit.
pub fn browse_revision_command(state: &AppState) -> CommandResult {
    let i18n = &state.i18n;
    match state.selected_commits_oldest_first().as_slice() {
        [oid] => Ok(vec![Action::OpenTreeBrowser { oid: *oid }]),
        [] => Err(i18n.t("menu.log.drop_no_selection").to_string()),
        _ => Err(i18n.t_fmt(
            "menu.log.need_single",
            &[("what", i18n.t("menu.log.browse_revision"))],
        )),
    }
}

/// Linear-branch collapsing is only offered on the unfiltered graph (IDEA
/// disables `Collapse Linear Branches` while filtering or in first-parent mode).
pub fn graph_collapse_available(state: &AppState) -> Result<(), String> {
    let i18n = &state.i18n;
    if state.repo_snapshot.is_none() || state.log.graph.cached.is_none() {
        return Err(i18n.t("toast.repo_not_loaded").to_string());
    }
    if state.log.graph.options.first_parent_only {
        return Err(i18n
            .t("menu.log.collapse_disabled_first_parent")
            .to_string());
    }
    if !state.log.filter.spec.is_empty() && !state.log.filter.spec.is_branch_only() {
        return Err(i18n.t("menu.log.collapse_disabled_filter").to_string());
    }
    Ok(())
}

/// `Collapse Linear Branch` (`zc`): the segment holding the selected commit,
/// else the expanded segment hanging below it.
pub fn graph_collapse_selected(state: &AppState) -> CommandResult {
    graph_collapse_available(state)?;
    let graph = &state.log.graph;
    let cached = graph.cached.as_ref().expect("checked above");
    cached
        .expanded_segments_at(graph.selected_idx)
        .first()
        .map(|&id| vec![Action::GraphCollapseSegment(id)])
        .ok_or_else(|| state.i18n.t("menu.log.no_linear_branch_here").to_string())
}

/// `Expand Linear Branch` (`zo`): collapsed segments below the selected commit.
pub fn graph_expand_selected(state: &AppState) -> CommandResult {
    graph_collapse_available(state)?;
    let graph = &state.log.graph;
    let cached = graph.cached.as_ref().expect("checked above");
    let ids = cached.collapsed_segments_below(graph.selected_idx);
    if ids.is_empty() {
        return Err(state.i18n.t("menu.log.nothing_collapsed_here").to_string());
    }
    Ok(vec![Action::GraphExpandSegments(ids)])
}

/// `Collapse All Linear Branches` (`zM`).
pub fn graph_collapse_all(state: &AppState) -> CommandResult {
    graph_collapse_available(state)?;
    let cached = state.log.graph.cached.as_ref().expect("checked above");
    if cached.segments.is_empty() && !state.log.graph.options.linear_bek {
        return Err(state.i18n.t("menu.log.no_linear_branches").to_string());
    }
    Ok(vec![Action::GraphCollapseAll])
}

/// `Expand All Linear Branches` (`zR`).
pub fn graph_expand_all(state: &AppState) -> CommandResult {
    graph_collapse_available(state)?;
    let has_bek = state
        .log
        .graph
        .cached
        .as_ref()
        .is_some_and(|c| !c.visible.bek_merges.is_empty());
    if !state.log.graph.collapse.is_active() && !has_bek {
        return Err(state.i18n.t("menu.log.nothing_collapsed").to_string());
    }
    Ok(vec![Action::GraphExpandAll])
}

/// Resolves `Checkout` for the selected commit row in `[2 Log]`.
pub fn commit_checkout(state: &AppState) -> CommandResult {
    require_marked_cursor(state)?;
    let i18n = &state.i18n;
    let Some(snap) = state.repo_snapshot.as_deref() else {
        return Err(i18n.t("menu.log.no_current_branch").to_string());
    };
    let Some(primary) = state.log_commit_at(state.log.graph.selected_idx) else {
        return Err(i18n.t("menu.log.drop_no_selection").to_string());
    };
    let oids = state.selected_commits_oldest_first();
    if oids.len() > 1 {
        return Err(i18n.t_fmt(
            "menu.log.need_single",
            &[("what", i18n.t("menu.branch.checkout"))],
        ));
    }
    state.require_no_ongoing()?;

    let local = snap
        .refs
        .iter()
        .find(|r| r.kind == RefKind::LocalBranch && r.target_oid == primary.oid)
        .map(|r| r.name.clone());
    Ok(match local {
        Some(branch) => op(GitOp::Checkout {
            target: branch,
            detach: false,
        }),
        None => op(GitOp::Checkout {
            target: primary.oid.to_string(),
            detach: true,
        }),
    })
}

/// A single mark can survive cursor-only movement onto another commit.
fn cursor_matches_single_mark(state: &AppState) -> bool {
    let graph = &state.log.graph;
    graph.selection_count() != 1 || graph.is_row_selected(graph.selected_idx)
}

fn require_marked_cursor(state: &AppState) -> Result<(), String> {
    if cursor_matches_single_mark(state) {
        Ok(())
    } else {
        Err(state.i18n.t("menu.log.cursor_outside_selection").to_owned())
    }
}

/// Resolves `Uncommit` (`HEAD` -> `HEAD~1` soft reset) for the selected commit row.
pub fn commit_uncommit(state: &AppState) -> CommandResult {
    require_marked_cursor(state)?;
    let i18n = &state.i18n;
    let Some(snap) = state.repo_snapshot.as_deref() else {
        return Err(i18n.t("menu.log.uncommit_only_head").to_string());
    };
    let Some(primary) = state.log_commit_at(state.log.graph.selected_idx) else {
        return Err(i18n.t("menu.log.uncommit_only_head").to_string());
    };
    let single = state.selected_commits_oldest_first().len() <= 1;
    let is_head = single && snap.head_oid == Some(primary.oid);
    if !is_head {
        return Err(i18n.t("menu.log.uncommit_only_head").to_string());
    }
    if primary.parents.is_empty() {
        return Err(i18n.t("menu.log.uncommit_root").to_string());
    }
    state.require_no_ongoing()?;
    Ok(vec![Action::UncommitHead])
}

/// Resolves `Reword` (HEAD fast path or history rewrite) for the selected commit row.
pub fn commit_reword(state: &AppState) -> CommandResult {
    require_marked_cursor(state)?;
    let i18n = &state.i18n;
    let Some(snap) = state.repo_snapshot.as_deref() else {
        return Err(i18n.t("menu.log.no_current_branch").to_string());
    };
    let Some(primary) = state.log_commit_at(state.log.graph.selected_idx) else {
        return Err(i18n.t("menu.log.drop_no_selection").to_string());
    };
    let oids = state.selected_commits_oldest_first();
    let single = oids.len() <= 1;
    let reword_lbl = i18n.t("menu.log.reword");
    if !single {
        return Err(i18n.t_fmt("menu.log.need_single", &[("what", reword_lbl)]));
    }
    let short = primary.oid.short();
    let reword_title = i18n.t_fmt("menu.log.reword_title", &[("short", &short)]);
    let is_head = snap.head_oid == Some(primary.oid);
    if is_head {
        state.require_no_ongoing()?;
        Ok(dialog(Dialog::Message(MessageDialog::new(
            reword_title,
            primary.full_message(),
            MessageIntent::RewordHead,
        ))))
    } else {
        let plan = state.rewrite_plan(primary.oid, "reword")?;
        let mut todo = plan.entries.clone();
        todo[0].action = TodoAction::Reword;
        Ok(dialog(Dialog::Message(MessageDialog::new(
            reword_title,
            plan.messages[0].clone(),
            MessageIntent::Rewrite {
                base: plan.base,
                todo,
                entry: 0,
            },
        ))))
    }
}

/// Resolves `Drop Commit(s)` confirmation dialog for `oids` (oldest-first).
pub fn commit_drop(state: &AppState, oids: &[Oid]) -> CommandResult {
    let i18n = &state.i18n;
    let Some(&oldest) = oids.first() else {
        return Err(i18n.t("menu.log.drop_no_selection").to_string());
    };
    let plan = state.rewrite_plan(oldest, "drop")?;
    let mut todo = plan.entries.clone();
    let mut subjects = Vec::new();
    for e in &mut todo {
        if oids.contains(&e.oid) {
            e.action = TodoAction::Drop;
            subjects.push(format!(
                "  • {} {}",
                e.oid.short(),
                truncate_to_width(&e.subject, 44)
            ));
        }
    }
    if subjects.len() != oids.len() {
        return Err(i18n.t("menu.log.drop_not_reachable").to_string());
    }
    let count_s = oids.len().to_string();
    let mut body = vec![i18n.t_fmt("menu.log.drop_confirm_body", &[("count", &count_s)])];
    body.extend(subjects);
    Ok(dialog(Dialog::Choice(ChoiceDialog::confirm(
        i18n.t("menu.log.drop_confirm_title"),
        body,
        i18n.t("menu.log.drop_confirm_btn"),
        i18n.cancel(),
        op(GitOp::RewriteHistory {
            base: plan.base,
            todo,
            no_verify: false,
        }),
    ))))
}

/// Resolves `Checkout` for a branch/tag node in the Branches tree or popup.
pub fn branch_checkout(state: &AppState, name: &str, kind: RefKind) -> CommandResult {
    let i18n = &state.i18n;
    let Some(snap) = state.repo_snapshot.as_deref() else {
        return Err(i18n.t("menu.branch.target_not_loaded").to_string());
    };
    state.require_no_ongoing()?;
    let current = snap.head_branch.as_deref();
    match kind {
        RefKind::LocalBranch | RefKind::Head => {
            if kind == RefKind::Head {
                let target = current.unwrap_or("HEAD");
                return Err(i18n.t_fmt("menu.branch.already_checked_out", &[("name", target)]));
            }
            let target = name.to_string();
            if current == Some(target.as_str()) {
                return Err(i18n.t_fmt("menu.branch.already_checked_out", &[("name", &target)]));
            }
            if let Some(wt) = snap.worktree_of_branch(&target) {
                return Err(i18n.t_fmt(
                    "menu.branch.checked_out_in_worktree",
                    &[("name", &target), ("worktree", &wt.name())],
                ));
            }
            Ok(op(GitOp::Checkout {
                target,
                detach: false,
            }))
        }
        RefKind::RemoteBranch => Ok(vec![Action::CheckoutRemoteBranch {
            remote_ref: name.to_string(),
        }]),
        RefKind::Tag => Ok(op(GitOp::Checkout {
            target: name.to_string(),
            detach: true,
        })),
    }
}

/// Resolves `Rename Branch` for a branch node.
pub fn branch_rename(state: &AppState, name: &str, kind: RefKind) -> CommandResult {
    let i18n = &state.i18n;
    let Some(snap) = state.repo_snapshot.as_deref() else {
        return Err(i18n.t("menu.branch.target_not_loaded").to_string());
    };
    match kind {
        RefKind::LocalBranch | RefKind::Head => {
            let target = if kind == RefKind::Head {
                match snap.head_branch.as_deref() {
                    Some(b) => b.to_string(),
                    None => return Err(i18n.t("menu.log.detached_no_branch").to_string()),
                }
            } else {
                name.to_string()
            };
            let mut existing = local_names(state);
            existing.retain(|n| n != &target);
            let has_upstream = snap
                .local_branch(&target)
                .and_then(|b| b.upstream.as_ref())
                .is_some();
            let mut input = InputDialog::new(
                i18n.t_fmt("dialog.rename_branch.title", &[("name", &target)]),
                i18n.t("dialog.rename_branch.prompt"),
                target.clone(),
                InputValidation::RefName {
                    what: "Branch",
                    existing,
                },
                InputIntent::RenameBranch { old: target },
            );
            if has_upstream {
                input = input.with_checkbox(i18n.t("dialog.rename_branch.unset_upstream"), false);
            }
            Ok(dialog(Dialog::Input(input)))
        }
        RefKind::RemoteBranch | RefKind::Tag => Err(String::new()),
    }
}

/// Resolves `Delete Branch` for a local or remote branch node.
pub fn branch_delete(state: &AppState, name: &str, kind: RefKind) -> CommandResult {
    let i18n = &state.i18n;
    let Some(snap) = state.repo_snapshot.as_deref() else {
        return Err(i18n.t("menu.branch.target_not_loaded").to_string());
    };
    match kind {
        RefKind::LocalBranch | RefKind::Head => {
            if kind == RefKind::Head {
                return Err(i18n.t("menu.branch.cannot_delete_current").to_string());
            }
            let target = name.to_string();
            if snap.head_branch.as_deref() == Some(target.as_str()) {
                return Err(i18n.t("menu.branch.cannot_delete_current").to_string());
            }
            Ok(vec![Action::PromptDeleteBranch { name: target }])
        }
        RefKind::RemoteBranch => {
            let (remote, short) = name.split_once('/').unwrap_or(("origin", name));
            Ok(dialog(Dialog::Choice(ChoiceDialog::confirm(
                i18n.t("menu.branch.delete_remote_title"),
                vec![
                    i18n.t_fmt(
                        "menu.branch.delete_remote_prompt",
                        &[("short", short), ("remote", remote)],
                    ),
                    i18n.t("menu.branch.delete_remote_warn").into(),
                ],
                i18n.t("menu.branch.delete_remote_title"),
                i18n.cancel(),
                op(GitOp::DeleteRemoteBranch {
                    remote: remote.to_string(),
                    branch: short.to_string(),
                }),
            ))))
        }
        RefKind::Tag => {
            if snap
                .refs
                .iter()
                .any(|r| r.kind == RefKind::Tag && r.name == name)
            {
                Ok(vec![Action::PromptDeleteTag {
                    name: name.to_string(),
                }])
            } else {
                Err(i18n.t_fmt("toast.tag_not_found", &[("name", name)]))
            }
        }
    }
}

/// Resolves a branch-scoped keyboard command against the currently selected node in
/// the Branches tree, without constructing or scanning any context menu.
pub fn selected_branch_command(state: &AppState, action: &KeyAction) -> Option<Vec<Action>> {
    let node = state.log.branches.selected_node()?;
    let BranchNodeKind::Leaf(kind) = node.kind else {
        return None;
    };
    let name = match node.ref_name.as_deref() {
        Some(n) => n,
        None if kind == RefKind::Head => "HEAD",
        None => return None,
    };
    let res = match action {
        KeyAction::Checkout => branch_checkout(state, name, kind),
        KeyAction::RenameBranch => branch_rename(state, name, kind),
        KeyAction::DeleteBranch => branch_delete(state, name, kind),
        _ => return None,
    };
    Some(notice_on_err(res))
}

/// Resolves `Annotate with Git Blame` for the currently selected file in Log
/// (`LogChangesTree` / `LogDetailsDiff`) or Commit (`CommitChangesTree` / `CommitDiffPreview`).
pub fn annotate_selected_file(state: &AppState) -> Option<Vec<Action>> {
    let res = if state.active_tab == WorkspaceTab::Log
        && matches!(
            state.focused_pane,
            PaneId::LogChangesTree | PaneId::LogDetailsDiff
        ) {
        annotate_log_change(state)
    } else if state.active_tab == WorkspaceTab::Commit
        && matches!(
            state.focused_pane,
            PaneId::CommitChangesTree | PaneId::CommitDiffPreview
        )
    {
        annotate_stage_entry(state)
    } else {
        return Some(Vec::new());
    };
    match res {
        Ok(actions) => Some(actions),
        Err(reason) if reason.is_empty() => Some(Vec::new()),
        Err(reason) => Some(vec![Action::Notice(reason)]),
    }
}

pub fn annotate_log_change(state: &AppState) -> CommandResult {
    let i18n = &state.i18n;
    let Some(bundle) = state.log.details.current_bundle(&state.diff_caches) else {
        return Err(i18n.t("menu.log_change.need_file").into());
    };
    let rows = state.log.details.change_rows(&state.diff_caches);
    let Some(row) = rows.get(state.log.details.changes.selected) else {
        return Err(i18n.t("menu.log_change.need_file").into());
    };
    let ChangeRowKind::File { change_idx } = row.kind else {
        return Err(i18n.t("menu.log_change.need_file").into());
    };
    let Some(change) = bundle.changes.get(change_idx) else {
        return Err(i18n.t("menu.log_change.need_file").into());
    };
    if bundle.key.mode != DetailsMode::Commits || bundle.key.oids.len() != 1 {
        return Err(i18n.t("menu.log_change.need_single_commit").into());
    }
    if change.kind == FileStatusKind::Deleted {
        return Err(i18n.t("menu.log_change.cannot_annotate_deleted").into());
    }
    Ok(vec![Action::OpenAnnotate {
        path: change.path.clone(),
        rev: Some(bundle.key.oids[0]),
    }])
}

pub fn annotate_stage_entry(state: &AppState) -> CommandResult {
    if state.focused_pane == PaneId::CommitDiffPreview {
        let path = state
            .stage_workbench
            .current_diff_key()
            .map(|k| k.path.as_str());
        return annotate_stage_diff(state, path);
    }
    annotate_stage_entry_at(state, state.stage_workbench.selected_idx())
}

pub fn annotate_stage_entry_at(state: &AppState, idx: usize) -> CommandResult {
    let i18n = &state.i18n;
    let group = state
        .stage_workbench
        .rows()
        .get(idx)
        .map(|r| r.group_kind());
    let Some(entry) = state.stage_entry_at(idx) else {
        return Err(i18n.t("menu.stage.select_file").into());
    };
    let untracked = group == Some(jbgit_core::StageNodeKind::Untracked)
        || entry.kind == FileStatusKind::Untracked;
    let ignored =
        group == Some(jbgit_core::StageNodeKind::Ignored) || entry.kind == FileStatusKind::Ignored;
    if untracked || ignored {
        return Err(i18n.t("menu.stage.only_tracked_history").into());
    }
    Ok(vec![Action::OpenAnnotate {
        path: entry.path,
        rev: None,
    }])
}

pub fn annotate_stage_diff(state: &AppState, path: Option<&str>) -> CommandResult {
    let Some(path) = path else {
        return Err(state.i18n.t("menu.stage.no_file_selected").into());
    };
    let is_untracked_or_ignored = state
        .stage_workbench
        .current_diff_key()
        .is_none_or(|k| k.side == StageDiffSide::Unstaged)
        && state.stage_workbench.status().is_some_and(|st| {
            st.untracked.iter().any(|e| e.path == path)
                || st.ignored.iter().any(|e| e.path == path)
                || st.unstaged.iter().any(|e| {
                    e.path == path
                        && matches!(e.kind, FileStatusKind::Untracked | FileStatusKind::Ignored)
                })
        });
    if is_untracked_or_ignored {
        return Err(state.i18n.t("menu.stage.only_tracked_history").into());
    }
    Ok(vec![Action::OpenAnnotate {
        path: path.to_string(),
        rev: None,
    }])
}

/// Commands inside `ModalLayer::Annotate` shared by keyboard routing and the
/// Annotate context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotateCommand {
    SelectionHistory,
    PreviousRev,
    ThisRev,
    ToggleDiff,
    ToggleCommitDetails,
    IgnoreWhitespace,
    DetectMoves,
    ToggleDateMode,
    CycleColorMode,
    ToggleHashColumn,
    ToggleAuthorColumn,
    ToggleDateColumn,
    LocateInLog,
    CopyHash,
}

impl AnnotateCommand {
    pub const fn key_action(self) -> Option<KeyAction> {
        match self {
            Self::SelectionHistory => Some(KeyAction::AnnotateSelectionHistory),
            Self::PreviousRev => Some(KeyAction::AnnotatePreviousRev),
            Self::ThisRev => Some(KeyAction::AnnotateThisRev),
            Self::ToggleDiff => Some(KeyAction::AnnotateToggleDiff),
            Self::ToggleCommitDetails => Some(KeyAction::AnnotateToggleDetails),
            Self::IgnoreWhitespace => Some(KeyAction::AnnotateIgnoreWhitespace),
            Self::DetectMoves => Some(KeyAction::AnnotateDetectMoves),
            Self::ToggleDateMode => Some(KeyAction::AnnotateToggleDateMode),
            Self::CycleColorMode => Some(KeyAction::AnnotateCycleColorMode),
            Self::ToggleHashColumn | Self::ToggleAuthorColumn | Self::ToggleDateColumn => None,
            Self::LocateInLog => Some(KeyAction::Confirm),
            Self::CopyHash => Some(KeyAction::CopyHash),
        }
    }

    pub const fn action(self) -> Action {
        match self {
            Self::SelectionHistory => Action::AnnotateShowSelectionHistory,
            Self::PreviousRev => Action::AnnotatePreviousRev,
            Self::ThisRev => Action::AnnotateThisRev,
            Self::ToggleDiff => Action::AnnotateToggleDiff,
            Self::ToggleCommitDetails => Action::AnnotateToggleCommitDetails,
            Self::IgnoreWhitespace => Action::AnnotateToggleWhitespace,
            Self::DetectMoves => Action::AnnotateToggleMoves,
            Self::ToggleDateMode => Action::AnnotateToggleDateMode,
            Self::CycleColorMode => Action::AnnotateCycleColorMode,
            Self::ToggleHashColumn => Action::AnnotateToggleHashColumn,
            Self::ToggleAuthorColumn => Action::AnnotateToggleAuthorColumn,
            Self::ToggleDateColumn => Action::AnnotateToggleDateColumn,
            Self::LocateInLog => Action::AnnotateJumpToLog,
            Self::CopyHash => Action::AnnotateCopyHash,
        }
    }
}

pub fn evaluate_annotate_command(state: &AppState, cmd: AnnotateCommand) -> CommandResult {
    let i18n = &state.i18n;
    let Some(ann) = state.modal_stack.annotate() else {
        return Err(String::new());
    };
    match cmd {
        AnnotateCommand::SelectionHistory => {
            if ann.selected_line_range().is_none() {
                return Err(i18n.t("menu.stage.no_selection_range").into());
            }
        }
        AnnotateCommand::PreviousRev => {
            let has_prev = ann.selected_line().is_some_and(|l| {
                if l.oid.is_zero() {
                    ann.key.rev.is_none()
                        && state
                            .repo_snapshot
                            .as_ref()
                            .and_then(|s| s.head_oid)
                            .is_some()
                } else {
                    ann.selected_previous().is_some()
                }
            });
            if !has_prev {
                return Err(i18n.t("toast.annotate_no_previous").into());
            }
        }
        AnnotateCommand::ThisRev | AnnotateCommand::LocateInLog | AnnotateCommand::CopyHash => {
            if ann.selected_line().is_none_or(|l| l.oid.is_zero()) {
                return Err(i18n.t("toast.annotate_uncommitted").into());
            }
        }
        AnnotateCommand::ToggleDiff
        | AnnotateCommand::ToggleCommitDetails
        | AnnotateCommand::IgnoreWhitespace
        | AnnotateCommand::DetectMoves
        | AnnotateCommand::ToggleDateMode
        | AnnotateCommand::CycleColorMode
        | AnnotateCommand::ToggleHashColumn
        | AnnotateCommand::ToggleAuthorColumn
        | AnnotateCommand::ToggleDateColumn => {}
    }
    Ok(vec![cmd.action()])
}
