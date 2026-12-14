//! Context-menu builders: Log commit rows, branch / remote /
//! tag submenus, Stage tree & diff menus, ongoing-operation actions and
//! `[3 Stash]` actions. Items whose preconditions fail stay visible but
//! disabled, carrying the reason shown in the footer.

mod branch;
mod log;
mod stage;
mod stash;

pub use branch::{branch_menu_items, ongoing_menu_items, ref_menu_items, remote_group_menu_items};
pub use log::{
    annotate_menu_items, file_history_menu_items, file_history_scope_menu_items,
    log_change_menu_items, log_commit_menu_items, log_diff_menu_items, log_empty_menu_items,
};
pub(crate) use log::{commit_stat_probe, log_menu_row};
pub use stage::{
    apply_patch_items, stage_diff_menu_items, stage_hunk_menu_items, stage_tree_menu_items,
};
pub use stash::{stash_button_actions, stash_file_menu_items, stash_menu_items};

use jbgit_core::GitOp;

use crate::app::{Action, AppState, ChangesHost, ContextMenuItem, DiffScope};
use crate::dialogs::Dialog;
use crate::diff_session::ChangesExpandState;
use crate::keymap::{self, KeyAction};

pub(super) fn run(
    label: impl Into<String>,
    m: Option<char>,
    sc: Option<&str>,
    a: Vec<Action>,
) -> ContextMenuItem {
    ContextMenuItem::run(label, m, sc, a)
}

pub(super) fn op(o: GitOp) -> Vec<Action> {
    vec![Action::RunGitOp(o)]
}

pub(super) fn dialog(d: Dialog) -> Vec<Action> {
    vec![Action::OpenDialog(Box::new(d))]
}

pub(super) fn local_names(state: &AppState) -> Vec<String> {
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

pub(super) fn ellipsize(s: &str, max: usize) -> String {
    crate::views::truncate_to_width(s, max)
}

/// Only advertise shortcuts reachable from the underlying pane, including
/// overrides in a higher-priority scope (Diff before Stash/Commit/Log).
pub(crate) fn active_shortcut(state: &AppState, action: &KeyAction) -> Option<String> {
    if !keymap::is_action_applicable(action, state) {
        return None;
    }
    keymap::resolve::resolve_shadowed_action_shortcut(
        state,
        &keymap::scopes_for_context(state),
        action,
    )
}

fn view_item(
    state: &AppState,
    label: &str,
    mnemonic: Option<char>,
    key: KeyAction,
    action: Action,
) -> ContextMenuItem {
    run(
        state.i18n.t(label),
        mnemonic,
        active_shortcut(state, &key).as_deref(),
        vec![action],
    )
}

fn changes_view_items(state: &AppState, host: ChangesHost) -> Vec<ContextMenuItem> {
    let changes = match host {
        ChangesHost::Log => &state.log.details.changes,
        ChangesHost::Stash => state.stash.changes(),
    };
    let group = state.i18n.t("menu.stage.opt_group_by_dir");
    let mut items = vec![run(
        format!("{} {group}", if changes.group_by_dir { "✓" } else { " " }),
        Some('v'),
        active_shortcut(state, &KeyAction::ToggleGroup).as_deref(),
        vec![Action::ChangesToggleGroupByDir(host)],
    )];
    let expand = changes.expand_state(&state.diff_caches);
    if matches!(
        expand,
        ChangesExpandState::AllCollapsed | ChangesExpandState::Mixed
    ) {
        items.push(view_item(
            state,
            "menu.stage.expand_all",
            None,
            KeyAction::ChangesExpandAll,
            Action::ChangesExpandAll(host, true),
        ));
    }
    if matches!(
        expand,
        ChangesExpandState::AllExpanded | ChangesExpandState::Mixed
    ) {
        items.push(view_item(
            state,
            "menu.stage.collapse_all",
            None,
            KeyAction::ChangesCollapseAll,
            Action::ChangesExpandAll(host, false),
        ));
    }
    items
}

fn diff_view_items(state: &AppState, scope: DiffScope) -> [ContextMenuItem; 4] {
    // Keep existing menu mnemonics; Stash reserves several for its own actions.
    let [split, context, whitespace, wrap] = match scope {
        DiffScope::Log => [Some('s'), Some('c'), Some('b'), Some('w')],
        DiffScope::Stage => [Some('t'), Some('o'), None, Some('w')],
        _ => [None; 4],
    };
    [
        view_item(
            state,
            if scope == DiffScope::Stage {
                "menu.stage.toggle_side_by_side"
            } else {
                "menu.log.toggle_side_by_side"
            },
            split,
            KeyAction::ToggleSideBySide,
            Action::DiffToggleSideBySide(scope),
        ),
        view_item(
            state,
            "menu.log.cycle_context",
            context,
            KeyAction::CycleDiffContext,
            Action::DiffCycleContext(scope),
        ),
        view_item(
            state,
            "menu.log.cycle_whitespace",
            whitespace,
            KeyAction::CycleDiffWhitespace,
            Action::DiffCycleWhitespace(scope),
        ),
        view_item(
            state,
            "menu.log.toggle_soft_wrap",
            wrap,
            KeyAction::ToggleDiffSoftWrap,
            Action::DiffToggleSoftWrap(scope),
        ),
    ]
}
