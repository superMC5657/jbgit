//! Unified, read-only input routing and context-menu builders for cascading
//! menus, dialogs, the branches popup, the ongoing banner, and the Stash tab.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jbgit_core::{ConflictChoice, GitOp, OngoingStep, PaneId};
use ratatui::layout::Rect;

use crate::app::{
    Action, AppState, ChangesHost, ContextMenuEntryKind, ContextMenuItem, DiffScope, MenuParent,
    ModalLayer,
};
use crate::branches_popup::activate_row;
use crate::config::KeymapScope;
use crate::graph::GraphRendererMode;
use crate::hit_test::{
    ChangesToolbarButton, ConflictMergeButtonKind, ConflictQueueButtonKind, DialogButtonKind,
    DiffToolbarButton, HitTarget, OngoingButton,
};
use crate::input_stage::{stage_empty_tree_context_menu_items, stage_tree_context_menu_items};
use crate::keymap::{KeyAction, catalog};
use crate::log_view::PresentationToggle;
use crate::menus;
use crate::views::overlays::{context_menu_rect, menu_item_row_y};

/// True when the layer directly beneath the open context menus is the
/// branches popup (actions then close the popup as well).
fn menus_over_branches_popup(state: &AppState) -> bool {
    state
        .modal_stack
        .iter()
        .rev()
        .find(|l| !matches!(l, ModalLayer::ContextMenu { .. }))
        .is_some_and(|l| matches!(l, ModalLayer::BranchesPopup { .. }))
}

pub(crate) fn ongoing_button_actions(state: &AppState, btn: OngoingButton) -> Vec<Action> {
    let Some(kind) = state.ongoing_kind() else {
        return Vec::new();
    };
    let step = |s| vec![Action::RunGitOp(GitOp::Ongoing { kind, step: s })];
    match btn {
        OngoingButton::Resolve => vec![Action::OngoingResolve],
        OngoingButton::Continue if state.conflicted_count() > 0 => {
            let count_s = state.conflicted_count().to_string();
            vec![Action::Notice(state.i18n.t_fmt(
                "toast.resolve_before_continue",
                &[("count", &count_s)],
            ))]
        }
        OngoingButton::Continue => step(OngoingStep::Continue),
        OngoingButton::Skip => {
            if kind.can_skip() {
                step(OngoingStep::Skip)
            } else {
                Vec::new()
            }
        }
        OngoingButton::Abort => step(OngoingStep::Abort),
    }
}

fn ref_identity_matches(
    r: &jbgit_core::RefInfo,
    name: &str,
    kind: jbgit_core::RefKind,
    target: jbgit_core::Oid,
) -> bool {
    r.kind == kind && r.target_oid == target && r.name == name
}

/// Activates item `idx` of the topmost context menu (pure read).
pub fn activate_top_menu_item(state: &AppState, idx: usize) -> Vec<Action> {
    let Some(ModalLayer::ContextMenu {
        anchor,
        items,
        depth,
        parent,
        ..
    }) = state.modal_stack.last()
    else {
        return Vec::new();
    };
    let Some(item) = items.get(idx) else {
        return Vec::new();
    };
    if let Some(reason) = &item.disabled_reason {
        return vec![Action::Notice(format!("{}: {reason}", item.label))];
    }
    let open = |children| {
        let screen = state.terminal_area;
        let rect = context_menu_rect(screen, *anchor, *parent, items);
        vec![Action::OpenSubmenu {
            parent: MenuParent {
                rect,
                row_y: state.hit_registry.find(|t| matches!(t, HitTarget::MenuItem { menu_depth, item_idx } if *menu_depth == *depth && *item_idx == idx))
                    .map_or_else(|| menu_item_row_y(screen, rect, items, idx), |r| r.rect.y),
                item_idx: idx,
            },
            items: children,
            depth: depth.saturating_add(1),
        }]
    };
    match &item.kind {
        ContextMenuEntryKind::Separator => Vec::new(),
        ContextMenuEntryKind::Submenu(children) => open(children.clone()),
        ContextMenuEntryKind::RefSubmenu {
            name,
            kind,
            target,
            ref_index,
        } => {
            if state.repo_snapshot.as_ref().is_some_and(|snap| {
                let matches =
                    |r: &jbgit_core::RefInfo| ref_identity_matches(r, name, *kind, *target);
                snap.refs.get(*ref_index).is_some_and(matches) || snap.refs.iter().any(matches)
            }) {
                open(menus::branch_menu_items(state, name, *kind))
            } else {
                vec![Action::Notice(
                    state.i18n.t("menu.log.ref_changed").to_owned(),
                )]
            }
        }
        ContextMenuEntryKind::Action(actions) => {
            let mut out = vec![Action::PopContextMenus];
            if menus_over_branches_popup(state) {
                out.push(Action::PopModal);
            }
            out.extend(actions.iter().cloned());
            out
        }
    }
}

fn shortcut_label_idx(items: &[ContextMenuItem], target: &str) -> Option<usize> {
    items.iter().position(|i| {
        !i.is_separator()
            && i.shortcut
                .as_deref()
                .is_some_and(|s| s.split(" / ").any(|p| p == target))
    })
}

fn literal_menu_shortcut(key: &KeyEvent, items: &[ContextMenuItem]) -> Option<usize> {
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return None;
    }
    match key.code {
        KeyCode::F(n @ 1..=12) if !key.modifiers.contains(KeyModifiers::SHIFT) => {
            shortcut_label_idx(items, &format!("F{n}"))
        }
        KeyCode::Char(ch) => {
            let target = ch.to_ascii_lowercase();
            items.iter().position(|i| {
                !i.is_separator() && i.mnemonic.is_some_and(|m| m.to_ascii_lowercase() == target)
            })
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuKeyCommand {
    Close,
    Step(isize),
    First,
    Last,
    Choose,
    Ignore,
    ActivateShortcut(usize),
}

fn context_menu_command(
    key: &KeyEvent,
    state: &AppState,
    items: &[ContextMenuItem],
    selected: usize,
) -> Option<MenuKeyCommand> {
    let is_plain_char = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        && matches!(key.code, KeyCode::Char(_));
    state.config.keymap.dispatch_key_or_else(
        &[KeymapScope::Menu, KeymapScope::Modal],
        key,
        |action| {
            Some(match action {
                KeyAction::Cancel | KeyAction::NavLeft => MenuKeyCommand::Close,
                KeyAction::CursorUp if !items.is_empty() => MenuKeyCommand::Step(-1),
                KeyAction::CursorDown if !items.is_empty() => MenuKeyCommand::Step(1),
                KeyAction::GotoTop if !items.is_empty() && !is_plain_char => MenuKeyCommand::First,
                KeyAction::GotoBottom if !items.is_empty() && !is_plain_char => {
                    MenuKeyCommand::Last
                }
                KeyAction::NavRight
                    if !items.get(selected).is_some_and(ContextMenuItem::is_submenu) =>
                {
                    MenuKeyCommand::Ignore
                }
                KeyAction::NavRight | KeyAction::Confirm | KeyAction::ModalToggle => {
                    MenuKeyCommand::Choose
                }
                KeyAction::MenuDeleteShortcut => shortcut_label_idx(items, "Del")
                    .map_or(MenuKeyCommand::Ignore, MenuKeyCommand::ActivateShortcut),
                _ => return None,
            })
        },
        || literal_menu_shortcut(key, items).map(MenuKeyCommand::ActivateShortcut),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContextMenuKeyHint {
    Close,
    Choose,
    Move,
}

/// Resolve a footer key against the same matcher as input, without activating
/// the item, cloning submenu rows, or scanning all refs during layout.
pub(crate) fn context_menu_key_hint(
    key: &KeyEvent,
    state: &AppState,
) -> Option<ContextMenuKeyHint> {
    let Some(ModalLayer::ContextMenu {
        items, selected, ..
    }) = state.modal_stack.last()
    else {
        return None;
    };
    if super::keyboard::route_global_priority_key(key, state).is_some() {
        return None;
    }

    match context_menu_command(key, state, items, *selected)? {
        MenuKeyCommand::Close => Some(ContextMenuKeyHint::Close),
        MenuKeyCommand::Step(_) | MenuKeyCommand::First | MenuKeyCommand::Last => {
            Some(ContextMenuKeyHint::Move)
        }
        MenuKeyCommand::Choose => menu_item_can_activate(state, items.get(*selected)?)
            .then_some(ContextMenuKeyHint::Choose),
        MenuKeyCommand::Ignore | MenuKeyCommand::ActivateShortcut(_) => None,
    }
}

fn menu_item_can_activate(state: &AppState, item: &ContextMenuItem) -> bool {
    item.is_enabled()
        && match &item.kind {
            ContextMenuEntryKind::Submenu(children) => !children.is_empty(),
            ContextMenuEntryKind::RefSubmenu {
                name,
                kind,
                target,
                ref_index,
            } => {
                // Real activation retries a moved ref; rendering must not scan on every frame.
                state
                    .repo_snapshot
                    .as_ref()
                    .and_then(|snap| snap.refs.get(*ref_index))
                    .is_some_and(|r| ref_identity_matches(r, name, *kind, *target))
            }
            ContextMenuEntryKind::Action(_) => true,
            ContextMenuEntryKind::Separator => false,
        }
}

/// The menu item a key activates directly, independent of the highlighted row.
/// Pane shortcuts and selection-dependent keys like Enter do not advertise
/// individual menu items. Never invoke actions just to check a rendered cue.
pub(crate) fn context_menu_shortcut_target(key: &KeyEvent, state: &AppState) -> Option<usize> {
    let Some(ModalLayer::ContextMenu {
        items, selected, ..
    }) = state.modal_stack.last()
    else {
        return None;
    };
    if super::keyboard::route_global_priority_key(key, state).is_some() {
        return None;
    }
    let MenuKeyCommand::ActivateShortcut(idx) = context_menu_command(key, state, items, *selected)?
    else {
        return None;
    };
    menu_item_can_activate(state, items.get(idx)?).then_some(idx)
}

pub fn route_context_menu_key(key: KeyEvent, state: &AppState) -> Vec<Action> {
    let Some(ModalLayer::ContextMenu {
        items,
        selected,
        depth,
        ..
    }) = state.modal_stack.last()
    else {
        return Vec::new();
    };
    let depth = *depth;
    let selected = *selected;
    match context_menu_command(&key, state, items, selected) {
        Some(MenuKeyCommand::Close) => vec![Action::PopModal],
        Some(MenuKeyCommand::Step(delta)) => {
            let idx =
                crate::nav::step_selectable(items, selected, delta, false, |i| !i.is_separator());
            vec![Action::ContextMenuSetSelected { depth, idx }]
        }
        Some(MenuKeyCommand::First) => {
            let idx = items
                .iter()
                .position(|i| !i.is_separator())
                .unwrap_or(selected);
            vec![Action::ContextMenuSetSelected { depth, idx }]
        }
        Some(MenuKeyCommand::Last) => {
            let idx = items
                .iter()
                .rposition(|i| !i.is_separator())
                .unwrap_or(selected);
            vec![Action::ContextMenuSetSelected { depth, idx }]
        }
        Some(MenuKeyCommand::Choose) => activate_top_menu_item(state, selected),
        Some(MenuKeyCommand::ActivateShortcut(idx)) => {
            let mut out = vec![Action::ContextMenuSetSelected { depth, idx }];
            out.extend(activate_top_menu_item(state, idx));
            out
        }
        Some(MenuKeyCommand::Ignore) | None => Vec::new(),
    }
}

/// Keyboard routing for the built-in three-pane 3-way conflict merge modal.
pub fn route_conflict_merge_key(key: &KeyEvent, state: &AppState) -> Vec<Action> {
    if state
        .modal_stack
        .conflict_merge()
        .is_some_and(|cm| cm.inline_editor.is_some())
    {
        return vec![Action::ConflictInlineEditKey(*key)];
    }
    let path = state
        .modal_stack
        .conflict_merge()
        .map(|cm| cm.path.clone())
        .unwrap_or_default();
    let matched = state.config.keymap.match_key_in_scopes(
        &[
            crate::config::KeymapScope::Conflict,
            crate::config::KeymapScope::Modal,
        ],
        key,
        |a| {
            matches!(
                a,
                crate::keymap::KeyAction::Cancel
                    | crate::keymap::KeyAction::ConflictSaveStage
                    | crate::keymap::KeyAction::CursorDown
                    | crate::keymap::KeyAction::CursorUp
                    | crate::keymap::KeyAction::NavLeft
                    | crate::keymap::KeyAction::NavRight
                    | crate::keymap::KeyAction::PageDown
                    | crate::keymap::KeyAction::PageUp
                    | crate::keymap::KeyAction::ConflictNextBlock
                    | crate::keymap::KeyAction::FocusNext
                    | crate::keymap::KeyAction::ConflictPrevBlock
                    | crate::keymap::KeyAction::FocusPrev
                    | crate::keymap::KeyAction::ConflictAutoResolve
                    | crate::keymap::KeyAction::ConflictToggleBase
                    | crate::keymap::KeyAction::ConflictChooseOurs
                    | crate::keymap::KeyAction::ConflictChooseTheirs
                    | crate::keymap::KeyAction::ConflictChooseBoth
                    | crate::keymap::KeyAction::ConflictChooseNeither
                    | crate::keymap::KeyAction::ConflictChooseUnresolved
                    | crate::keymap::KeyAction::ConflictInlineEdit
                    | crate::keymap::KeyAction::ConflictAcceptAllOurs
                    | crate::keymap::KeyAction::ConflictAcceptAllTheirs
                    | crate::keymap::KeyAction::ConflictMergetool
                    | crate::keymap::KeyAction::ConflictExternalMergetool
                    | crate::keymap::KeyAction::EditFile
            )
        },
    );
    match matched {
        Some(crate::keymap::KeyAction::Cancel) => vec![Action::PopModal],
        Some(crate::keymap::KeyAction::ConflictSaveStage) => vec![Action::ConflictSaveAndStage],
        Some(crate::keymap::KeyAction::CursorDown) => vec![Action::ConflictScroll(1)],
        Some(crate::keymap::KeyAction::CursorUp) => vec![Action::ConflictScroll(-1)],
        Some(crate::keymap::KeyAction::NavLeft) => vec![Action::ConflictHorizontalScroll(-4)],
        Some(crate::keymap::KeyAction::NavRight) => vec![Action::ConflictHorizontalScroll(4)],
        Some(crate::keymap::KeyAction::PageDown) => vec![Action::ConflictScroll(10)],
        Some(crate::keymap::KeyAction::PageUp) => vec![Action::ConflictScroll(-10)],
        Some(crate::keymap::KeyAction::ConflictNextBlock | crate::keymap::KeyAction::FocusNext) => {
            vec![Action::ConflictSelectBlock(1)]
        }
        Some(crate::keymap::KeyAction::ConflictPrevBlock | crate::keymap::KeyAction::FocusPrev) => {
            vec![Action::ConflictSelectBlock(-1)]
        }
        Some(crate::keymap::KeyAction::ConflictAutoResolve) => {
            vec![Action::ConflictApplyNonConflicting]
        }
        Some(crate::keymap::KeyAction::ConflictToggleBase) => vec![Action::ConflictToggleBase],
        Some(crate::keymap::KeyAction::ConflictChooseOurs) => {
            vec![Action::ConflictApplyChoice(ConflictChoice::Ours)]
        }
        Some(crate::keymap::KeyAction::ConflictChooseTheirs) => {
            vec![Action::ConflictApplyChoice(ConflictChoice::Theirs)]
        }
        Some(crate::keymap::KeyAction::ConflictChooseBoth) => {
            vec![Action::ConflictApplyChoice(ConflictChoice::BothOursFirst)]
        }
        Some(crate::keymap::KeyAction::ConflictChooseNeither) => {
            vec![Action::ConflictApplyChoice(ConflictChoice::Neither)]
        }
        Some(crate::keymap::KeyAction::ConflictChooseUnresolved) => {
            vec![Action::ConflictApplyChoice(ConflictChoice::Unresolved)]
        }
        Some(crate::keymap::KeyAction::ConflictInlineEdit) => vec![Action::ConflictStartInlineEdit],
        Some(crate::keymap::KeyAction::ConflictAcceptAllOurs) => {
            vec![Action::ConflictAcceptAll(ConflictChoice::Ours)]
        }
        Some(crate::keymap::KeyAction::ConflictAcceptAllTheirs) => {
            vec![Action::ConflictAcceptAll(ConflictChoice::Theirs)]
        }
        Some(
            crate::keymap::KeyAction::ConflictMergetool
            | crate::keymap::KeyAction::ConflictExternalMergetool,
        ) if !path.is_empty() => vec![Action::OpenExternalMergetool(path)],
        Some(crate::keymap::KeyAction::EditFile) if !path.is_empty() => {
            vec![Action::OpenExternalEditorFile(Some(path))]
        }
        _ => Vec::new(),
    }
}

/// Keyboard routing for the multi-file Conflict Queue modal.
pub fn route_conflict_queue_key(key: &KeyEvent, state: &AppState) -> Vec<Action> {
    let matched = state.config.keymap.match_key_in_scopes(
        &[
            crate::config::KeymapScope::Conflict,
            crate::config::KeymapScope::Modal,
        ],
        key,
        |a| {
            matches!(
                a,
                crate::keymap::KeyAction::Cancel
                    | crate::keymap::KeyAction::CursorDown
                    | crate::keymap::KeyAction::CursorUp
                    | crate::keymap::KeyAction::PageDown
                    | crate::keymap::KeyAction::PageUp
                    | crate::keymap::KeyAction::GotoTop
                    | crate::keymap::KeyAction::GotoBottom
                    | crate::keymap::KeyAction::ModalToggle
                    | crate::keymap::KeyAction::ConflictAutoResolve
                    | crate::keymap::KeyAction::ConflictSaveStage
                    | crate::keymap::KeyAction::ConflictMergetool
                    | crate::keymap::KeyAction::ConflictChooseOurs
                    | crate::keymap::KeyAction::ConflictChooseTheirs
                    | crate::keymap::KeyAction::ConflictRevertResolved
                    | crate::keymap::KeyAction::ConflictExternalMergetool
            )
        },
    );
    match matched {
        Some(crate::keymap::KeyAction::Cancel) => vec![Action::PopModal],
        Some(crate::keymap::KeyAction::CursorDown) => vec![Action::ConflictQueueMove(1)],
        Some(crate::keymap::KeyAction::CursorUp) => vec![Action::ConflictQueueMove(-1)],
        Some(crate::keymap::KeyAction::PageDown) => vec![Action::ConflictQueueMove(10)],
        Some(crate::keymap::KeyAction::PageUp) => vec![Action::ConflictQueueMove(-10)],
        Some(crate::keymap::KeyAction::GotoTop) => vec![Action::ConflictQueueSelect(0)],
        Some(crate::keymap::KeyAction::GotoBottom) => {
            vec![Action::ConflictQueueSelect(usize::MAX)]
        }
        Some(crate::keymap::KeyAction::ModalToggle) => vec![Action::ConflictQueueToggleSelect],
        Some(crate::keymap::KeyAction::ConflictAutoResolve) => {
            vec![Action::ConflictQueueToggleSelectAll]
        }
        Some(
            crate::keymap::KeyAction::ConflictSaveStage
            | crate::keymap::KeyAction::ConflictMergetool,
        ) => vec![Action::ConflictQueueMergeSelected],
        Some(crate::keymap::KeyAction::ConflictChooseOurs) => {
            vec![Action::ConflictQueueAcceptSide(true)]
        }
        Some(crate::keymap::KeyAction::ConflictChooseTheirs) => {
            vec![Action::ConflictQueueAcceptSide(false)]
        }
        Some(crate::keymap::KeyAction::ConflictRevertResolved) => {
            vec![Action::ConflictQueueRevertResolved]
        }
        Some(crate::keymap::KeyAction::ConflictExternalMergetool) => {
            vec![Action::ConflictQueueMergetool]
        }
        _ => Vec::new(),
    }
}

/// Left-clicks on overlay / workbench hit targets (dialogs, popup, banner, stash, …).
pub fn route_overlay_and_stash_click(
    target: &HitTarget,
    state: &AppState,
    is_double: bool,
) -> Option<Vec<Action>> {
    let actions = match target {
        HitTarget::MenuBody { .. } | HitTarget::DialogBody => Vec::new(),
        HitTarget::DialogOption(i) => {
            let confirm = match state.modal_stack.last() {
                Some(ModalLayer::Dialog(d)) => match d.as_ref() {
                    crate::dialogs::Dialog::Choice(c) => !c.radio || is_double,
                    _ => false,
                },
                _ => false,
            };
            vec![Action::DialogSelectOption { idx: *i, confirm }]
        }
        HitTarget::DialogButton(DialogButtonKind::Confirm) => vec![Action::DialogConfirm],
        HitTarget::DialogButton(DialogButtonKind::Cancel) => vec![Action::PopModal],
        HitTarget::DialogButton(DialogButtonKind::Fetch) => vec![Action::PullDialogFetch],
        HitTarget::DialogCheckbox => vec![Action::DialogToggleCheckbox],
        HitTarget::DialogSecondaryCheckbox => vec![Action::DialogToggleSecondaryCheckbox],
        HitTarget::RepoSwitcherRow(row) => {
            let mut out = vec![Action::RepoSwitcherSetState {
                query: match state.modal_stack.last() {
                    Some(ModalLayer::RepoSwitcher(rs)) => rs.query.clone(),
                    _ => String::new(),
                },
                selected: *row,
            }];
            if is_double && let Some(ModalLayer::RepoSwitcher(rs)) = state.modal_stack.last() {
                out = crate::repo_switcher::activate_row(rs, *row);
            }
            out
        }
        HitTarget::WelcomeItem(idx) => {
            let mut out = vec![Action::WelcomeSelect(*idx)];
            if let Some(ModalLayer::Welcome(ws)) = state.modal_stack.last() {
                out.extend(ws.activate_index(*idx));
            }
            out
        }
        HitTarget::CloneField(field) => {
            use crate::repo_lifecycle::{CloneDialogAction, CloneField};
            let mut out = vec![Action::CloneRepoUpdate(CloneDialogAction::SetFocus(*field))];
            if *field == CloneField::RecurseSubmodules {
                out.push(Action::CloneRepoUpdate(CloneDialogAction::ToggleSubmodules));
            }
            out
        }
        HitTarget::CloneButton { submit: true } => vec![Action::CloneRepoSubmit],
        HitTarget::CloneButton { submit: false } => vec![Action::PopModal],
        HitTarget::ApplyPatchMode(mode) => vec![Action::ApplyPatch(
            crate::patch_view::ApplyPatchAction::SetMode(Some(*mode)),
        )],
        HitTarget::ApplyPatchToggleReverse => vec![Action::ApplyPatch(
            crate::patch_view::ApplyPatchAction::ToggleReverse,
        )],
        HitTarget::ApplyPatchStrip(delta) => vec![Action::ApplyPatch(
            crate::patch_view::ApplyPatchAction::AdjustStrip(*delta),
        )],
        HitTarget::ApplyPatchEditDir => vec![Action::ApplyPatch(
            crate::patch_view::ApplyPatchAction::StartDirEdit,
        )],
        HitTarget::ApplyPatchFileCheck(idx) => vec![Action::ApplyPatch(
            crate::patch_view::ApplyPatchAction::ToggleFile(Some(*idx)),
        )],
        HitTarget::ApplyPatchFileRow(idx) => {
            use crate::patch_view::ApplyPatchAction;
            let mut out = vec![Action::ApplyPatch(ApplyPatchAction::Select(*idx))];
            if is_double {
                out.push(Action::ApplyPatch(ApplyPatchAction::OpenPreview));
            }
            out
        }
        HitTarget::ApplyPatchPreview => Vec::new(),
        HitTarget::ApplyPatchButton { apply: true } => vec![Action::ApplyPatch(
            crate::patch_view::ApplyPatchAction::Confirm,
        )],
        HitTarget::ApplyPatchButton { apply: false } => vec![Action::PopModal],
        HitTarget::TreeBrowserSearchRow(idx) => {
            use crate::tree_browser::TreeBrowserAction;
            let mut out = vec![Action::TreeBrowser(TreeBrowserAction::SearchSelect(*idx))];
            if is_double {
                out.push(Action::TreeBrowser(TreeBrowserAction::SearchConfirm));
            }
            out
        }
        HitTarget::TreeBrowserRow(idx) => {
            use crate::tree_browser::TreeBrowserAction;
            if is_double {
                vec![Action::TreeBrowser(TreeBrowserAction::Toggle(*idx))]
            } else {
                vec![Action::TreeBrowser(TreeBrowserAction::Select(*idx))]
            }
        }
        HitTarget::TreeBrowserPreview => Vec::new(),
        HitTarget::WorktreesRow(idx) => {
            let mut out = vec![Action::WorktreesSelect(*idx)];
            if is_double {
                // Re-evaluated after the selection lands on the clicked row.
                out.push(Action::WorktreesOpenSelected);
            }
            out
        }
        HitTarget::RemotesRow(idx) => {
            let mut out = vec![Action::RemotesSelect(*idx)];
            if is_double {
                let probe = crate::remotes_view::RemotesState {
                    selected: *idx,
                    ..Default::default()
                };
                if let Some(r) = crate::remotes_view::selected_remote(state, &probe) {
                    out.push(Action::OpenDialog(Box::new(
                        crate::dialogs::set_remote_url_dialog(
                            state.repo_snapshot.as_deref(),
                            &r.name,
                            false,
                            &state.i18n,
                        ),
                    )));
                }
            }
            out
        }
        HitTarget::BranchPopupRow(idx) => {
            let idx = *idx;
            let query = match state.modal_stack.last() {
                Some(ModalLayer::BranchesPopup { query, .. }) => query.clone(),
                _ => return Some(Vec::new()),
            };
            let mut out = vec![Action::PopupSetState {
                query: query.clone(),
                selected: idx,
            }];
            out.extend(activate_row(state, &query, idx));
            out
        }
        HitTarget::FilterEditorRow(idx) => {
            let Some(ModalLayer::FilterEditor { field, query, .. }) = state.modal_stack.last()
            else {
                return Some(Vec::new());
            };
            let field = *field;
            let snap = state.repo_snapshot.as_deref();
            let has_fav = !state
                .log
                .favorite_branch_names(state.repo_snapshot.as_ref())
                .is_empty();
            let hist = state.log.filter.history_for(field);
            let suggestions =
                crate::log_view::filter_suggestions_with_context(field, snap, query, has_fav, hist);
            if let Some(s) = suggestions.get(*idx) {
                let expr = crate::log_view::apply_filter_suggestion(field, query, s);
                vec![Action::PopModal, Action::ApplyFilterField { field, expr }]
            } else {
                Vec::new()
            }
        }
        HitTarget::BranchPopupStar(idx) => {
            let query = match state.modal_stack.last() {
                Some(ModalLayer::BranchesPopup { query, .. }) => query.clone(),
                _ => String::new(),
            };
            let rows = crate::branches_popup::build_popup_rows(state, &query);
            match rows.get(*idx) {
                Some(crate::branches_popup::PopupRow::Branch(b)) => {
                    vec![Action::ToggleFavoriteRef {
                        full: b.full_ref.clone(),
                        short: b.short.clone(),
                    }]
                }
                _ => Vec::new(),
            }
        }
        HitTarget::BranchPopupFetch => vec![Action::PopModal, Action::RunGitOp(GitOp::Fetch)],
        HitTarget::BranchPopupSettings => vec![crate::branches_popup::settings_menu_action(state)],
        HitTarget::BisectBanner(btn) => {
            use crate::hit_test::BisectButton;
            let op = match btn {
                BisectButton::Good => GitOp::BisectMark {
                    good: true,
                    rev: None,
                },
                BisectButton::Bad => GitOp::BisectMark {
                    good: false,
                    rev: None,
                },
                BisectButton::Skip => GitOp::BisectSkip,
                BisectButton::Reset => GitOp::BisectReset,
            };
            vec![Action::RunGitOp(op)]
        }
        HitTarget::OngoingBanner(btn) => return Some(ongoing_button_actions(state, *btn)),
        HitTarget::NotificationAction => vec![Action::NotificationActivate],
        HitTarget::NotificationDismiss => vec![Action::NotificationDismiss],
        HitTarget::StashRow(i) => vec![
            Action::FocusPane(PaneId::StashList),
            Action::StashSelect(*i),
        ],
        HitTarget::StashChangeRow(i) => vec![
            Action::FocusPane(PaneId::StashDiffPreview),
            Action::ChangesSelect(ChangesHost::Stash, *i),
        ],
        HitTarget::StashToolbar(btn) => menus::stash_button_actions(state, *btn),
        HitTarget::StashChangesToolbar(btn) => match btn {
            ChangesToolbarButton::GroupByDir => {
                vec![Action::ChangesToggleGroupByDir(ChangesHost::Stash)]
            }
            ChangesToolbarButton::ExpandAll => {
                vec![Action::ChangesExpandAll(ChangesHost::Stash, true)]
            }
            ChangesToolbarButton::CollapseAll => {
                vec![Action::ChangesExpandAll(ChangesHost::Stash, false)]
            }
            _ => Vec::new(),
        },
        HitTarget::StashDiffToolbar(btn) => match btn {
            DiffToolbarButton::SideBySide => vec![Action::DiffToggleSideBySide(DiffScope::Stash)],
            DiffToolbarButton::Context => vec![Action::DiffCycleContext(DiffScope::Stash)],
            DiffToolbarButton::Whitespace => vec![Action::DiffCycleWhitespace(DiffScope::Stash)],
            DiffToolbarButton::SoftWrap => vec![Action::DiffToggleSoftWrap(DiffScope::Stash)],
            _ => Vec::new(),
        },
        HitTarget::ConflictMergeBlock(id) => {
            if state
                .modal_stack
                .conflict_merge()
                .is_some_and(|cm| cm.inline_editor.is_some())
            {
                Vec::new()
            } else {
                vec![Action::ConflictSetBlock(*id)]
            }
        }
        HitTarget::ConflictMergeButton(btn) => {
            let inline_open = state
                .modal_stack
                .conflict_merge()
                .is_some_and(|cm| cm.inline_editor.is_some());
            if inline_open {
                return Some(match btn {
                    ConflictMergeButtonKind::SaveAndStage => vec![
                        Action::ConflictInlineEditCommit,
                        Action::ConflictSaveAndStage,
                    ],
                    ConflictMergeButtonKind::Cancel => vec![Action::ConflictInlineEditCancel],
                    _ => Vec::new(),
                });
            }
            let path = state
                .modal_stack
                .conflict_merge()
                .map(|cm| cm.path.clone())
                .unwrap_or_default();
            match btn {
                ConflictMergeButtonKind::ApplyNonConflicting => {
                    vec![Action::ConflictApplyNonConflicting]
                }
                ConflictMergeButtonKind::ToggleBase => vec![Action::ConflictToggleBase],
                ConflictMergeButtonKind::AcceptOurs => {
                    vec![Action::ConflictApplyChoice(ConflictChoice::Ours)]
                }
                ConflictMergeButtonKind::AcceptTheirs => {
                    vec![Action::ConflictApplyChoice(ConflictChoice::Theirs)]
                }
                ConflictMergeButtonKind::AcceptBoth => {
                    vec![Action::ConflictApplyChoice(ConflictChoice::BothOursFirst)]
                }
                ConflictMergeButtonKind::AcceptNeither => {
                    vec![Action::ConflictApplyChoice(ConflictChoice::Neither)]
                }
                ConflictMergeButtonKind::InlineEdit => vec![Action::ConflictStartInlineEdit],
                ConflictMergeButtonKind::ResetBlock => {
                    vec![Action::ConflictApplyChoice(ConflictChoice::Unresolved)]
                }
                ConflictMergeButtonKind::AcceptAllOurs => {
                    vec![Action::ConflictAcceptAll(ConflictChoice::Ours)]
                }
                ConflictMergeButtonKind::AcceptAllTheirs => {
                    vec![Action::ConflictAcceptAll(ConflictChoice::Theirs)]
                }
                ConflictMergeButtonKind::Mergetool if !path.is_empty() => {
                    vec![Action::OpenExternalMergetool(path)]
                }
                ConflictMergeButtonKind::ExternalEditor if !path.is_empty() => {
                    vec![Action::OpenExternalEditorFile(Some(path))]
                }
                ConflictMergeButtonKind::Mergetool | ConflictMergeButtonKind::ExternalEditor => {
                    Vec::new()
                }
                ConflictMergeButtonKind::SaveAndStage => vec![Action::ConflictSaveAndStage],
                ConflictMergeButtonKind::Cancel => vec![Action::PopModal],
            }
        }
        HitTarget::ConflictQueueRow(idx) => {
            if is_double {
                vec![
                    Action::ConflictQueueSelect(*idx),
                    Action::ConflictQueueMergeSelected,
                ]
            } else {
                vec![Action::ConflictQueueSelect(*idx)]
            }
        }
        HitTarget::ConflictQueueButton(btn) => match btn {
            ConflictQueueButtonKind::Merge => vec![Action::ConflictQueueMergeSelected],
            ConflictQueueButtonKind::AcceptYours => vec![Action::ConflictQueueAcceptSide(true)],
            ConflictQueueButtonKind::AcceptTheirs => vec![Action::ConflictQueueAcceptSide(false)],
            ConflictQueueButtonKind::RevertResolved => vec![Action::ConflictQueueRevertResolved],
            ConflictQueueButtonKind::Mergetool => vec![Action::ConflictQueueMergetool],
            ConflictQueueButtonKind::Close => vec![Action::PopModal],
        },
        HitTarget::BranchCleanupRow(idx) => {
            vec![
                Action::BranchCleanupSelect(*idx),
                Action::BranchCleanupToggle,
            ]
        }
        HitTarget::BranchCleanupButton(btn) => match btn {
            crate::hit_test::BranchCleanupButtonKind::Delete => vec![Action::BranchCleanupConfirm],
            crate::hit_test::BranchCleanupButtonKind::CycleBase => {
                vec![Action::BranchCleanupCycleBase]
            }
            crate::hit_test::BranchCleanupButtonKind::Close => vec![Action::PopModal],
        },
        HitTarget::BranchCompareCycle => vec![Action::CycleBranchCompareDirection],
        HitTarget::BranchCompareTreeDiff => vec![Action::ToggleBranchCompareTreeDiff],
        HitTarget::BranchCompareClose => vec![Action::CloseBranchCompare],
        _ => return None,
    };
    Some(actions)
}

pub(crate) fn keyboard_context_menu(state: &AppState) -> Option<Vec<Action>> {
    let (target, anchor) = keyboard_menu_target(state)?;
    Some(vec![Action::OpenContextMenuForTarget { target, anchor }])
}

/// Pre-selection actions to run BEFORE building menu items for `target`.
pub(crate) fn preselect_actions_for_menu_target(
    target: &HitTarget,
    state: &AppState,
) -> Vec<Action> {
    match target {
        HitTarget::CommitTableRow { visible_row, .. }
        | HitTarget::CommitSignatureCell { visible_row, .. }
        | HitTarget::GraphPrintElement { visible_row, .. } => {
            if !state.log.graph.is_row_selected(*visible_row) {
                vec![
                    Action::FocusPane(PaneId::LogCommitTable),
                    Action::SelectLogRow(*visible_row),
                ]
            } else {
                vec![Action::FocusPane(PaneId::LogCommitTable)]
            }
        }
        HitTarget::CommitRefPill { visible_row, .. }
        | HitTarget::CommitRefOverflow { visible_row, .. } => {
            if state.log.graph.selected_idx != *visible_row {
                vec![
                    Action::FocusPane(PaneId::LogCommitTable),
                    Action::SelectLogRow(*visible_row),
                ]
            } else {
                Vec::new()
            }
        }
        HitTarget::StageDiffLine { row_idx } => {
            let mut out = vec![Action::FocusPane(PaneId::CommitDiffPreview)];
            let preserve_visual = state
                .stage_workbench
                .selected_visual_bounds()
                .is_some_and(|(lo, hi)| (lo..=hi).contains(row_idx));
            if !preserve_visual {
                out.push(Action::StageDiffSelectLine {
                    row_idx: *row_idx,
                    extend: false,
                });
            }
            out
        }
        HitTarget::StageDiffGutter { row_idx, .. } => vec![
            Action::FocusPane(PaneId::CommitDiffPreview),
            Action::StageDiffSelectLine {
                row_idx: *row_idx,
                extend: false,
            },
        ],
        HitTarget::DiffHunkAction { .. } => vec![Action::FocusPane(PaneId::CommitDiffPreview)],
        HitTarget::DiffArea if state.active_tab == jbgit_core::WorkspaceTab::Commit => {
            vec![Action::FocusPane(PaneId::CommitDiffPreview)]
        }
        HitTarget::DiffArea => vec![Action::FocusPane(PaneId::LogDetailsDiff)],
        HitTarget::StashRow(i) => vec![
            Action::FocusPane(PaneId::StashList),
            Action::StashSelect(*i),
        ],
        HitTarget::StashChangeRow(i) => {
            let mut out = vec![Action::FocusPane(PaneId::StashDiffPreview)];
            if state.stash.changes().selected != *i {
                out.push(Action::ChangesSelect(ChangesHost::Stash, *i));
            }
            out
        }
        HitTarget::LogChangeRow { idx } => {
            let mut out = vec![Action::FocusPane(PaneId::LogChangesTree)];
            if state.log.details.changes.selected != *idx {
                out.push(Action::ChangesSelect(ChangesHost::Log, *idx));
            }
            out
        }
        HitTarget::FileHistoryRow { idx } => {
            if state
                .modal_stack
                .file_history()
                .is_some_and(|fh| fh.selected != *idx)
            {
                vec![Action::FileHistorySelect {
                    idx: *idx,
                    extend: false,
                }]
            } else {
                Vec::new()
            }
        }
        HitTarget::AnnotateLine { line_idx } => {
            let preserve_visual = state
                .modal_stack
                .annotate()
                .and_then(|ann| ann.selected_visual_bounds())
                .is_some_and(|(lo, hi)| (lo..=hi).contains(line_idx));
            if preserve_visual {
                Vec::new()
            } else {
                vec![Action::AnnotateSelectLine {
                    line_idx: *line_idx,
                    extend: false,
                }]
            }
        }
        HitTarget::Pane(PaneId::LogChangesTree) => vec![Action::FocusPane(PaneId::LogChangesTree)],
        HitTarget::BranchTreeNode { row: idx, .. } => {
            if state.log.branches.selected != *idx {
                vec![
                    Action::FocusPane(PaneId::LogBranchesTree),
                    Action::SelectBranchRow(*idx),
                ]
            } else {
                Vec::new()
            }
        }
        HitTarget::ChangesTreeNode { node_id, .. } => vec![
            Action::FocusPane(PaneId::CommitChangesTree),
            Action::SelectCommitStageContextRow(node_id.0 as usize),
        ],
        HitTarget::ConsoleCommandRow { idx } => {
            if state.console.selected_idx() != *idx {
                vec![
                    Action::FocusPane(PaneId::ConsoleCommandList),
                    Action::SelectConsoleRow(*idx),
                ]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

/// Pure menu-item builder for `target` after pre-selection has been applied to `state`.
pub(crate) fn build_menu_items_for_target(
    target: &HitTarget,
    state: &AppState,
) -> Option<Vec<ContextMenuItem>> {
    let items = match target {
        HitTarget::CommitTableRow { .. }
        | HitTarget::CommitSignatureCell { .. }
        | HitTarget::GraphPrintElement { .. } => menus::log_commit_menu_items(state),
        HitTarget::Pane(PaneId::LogCommitTable) => {
            if state.log_commit_at(menus::log_menu_row(state)).is_some() {
                menus::log_commit_menu_items(state)
            } else {
                menus::log_empty_menu_items(state)
            }
        }
        HitTarget::CommitRefPill {
            visible_row,
            ref_name,
            ..
        } => {
            let mut items = menus::ref_menu_items(state, ref_name);
            if items.is_empty() {
                items = menus::log_commit_menu_items(state);
            } else {
                let short = short_of_row(state, *visible_row);
                items.push(ContextMenuItem::separator());
                items.push(ContextMenuItem::submenu(
                    state
                        .i18n
                        .t_fmt("menu.log.commit_sub", &[("short", &short)]),
                    Some('i'),
                    menus::log_commit_menu_items(state),
                ));
                items.push(ContextMenuItem::submenu(
                    state.i18n.t("menu.log.presentation"),
                    Some('v'),
                    presentation_menu_items(state),
                ));
            }
            items
        }
        HitTarget::CommitRefOverflow { hidden_refs, .. } => hidden_refs
            .iter()
            .map(|name| {
                let mut sub = menus::ref_menu_items(state, name);
                if sub.is_empty() {
                    sub.push(ContextMenuItem::run(
                        state.i18n.t_fmt("menu.log.show_log_for", &[("name", name)]),
                        Some('l'),
                        None,
                        vec![Action::RunCliProbe(vec![
                            "log".into(),
                            "-n".into(),
                            "10".into(),
                            "--oneline".into(),
                            name.clone(),
                        ])],
                    ));
                }
                ContextMenuItem::submenu(name.clone(), None, sub)
            })
            .collect(),
        HitTarget::StageDiffLine { .. }
        | HitTarget::StageDiffGutter { .. }
        | HitTarget::Pane(PaneId::CommitDiffPreview) => menus::stage_diff_menu_items(state),
        HitTarget::DiffHunkAction { hunk_idx, .. } => {
            menus::stage_hunk_menu_items(state, *hunk_idx)
        }
        HitTarget::DiffArea if state.active_tab == jbgit_core::WorkspaceTab::Commit => {
            menus::stage_diff_menu_items(state)
        }
        HitTarget::DiffArea => menus::log_diff_menu_items(state),
        HitTarget::Pane(PaneId::LogDetailsDiff) if state.log_diff_is_visible() => {
            menus::log_diff_menu_items(state)
        }
        HitTarget::StashRow(_) | HitTarget::Pane(PaneId::StashList) => {
            menus::stash_menu_items(state)
        }
        HitTarget::StashChangeRow(_) | HitTarget::Pane(PaneId::StashDiffPreview) => {
            menus::stash_file_menu_items(state)
        }
        HitTarget::OngoingBanner(_) => {
            let kind = state.ongoing_kind()?;
            menus::ongoing_menu_items(state, kind)
        }
        HitTarget::LogChangeRow { .. } | HitTarget::Pane(PaneId::LogChangesTree) => {
            menus::log_change_menu_items(state)
        }
        HitTarget::FileHistoryRow { .. }
        | HitTarget::FileHistoryListArea
        | HitTarget::FileHistoryDiffArea => menus::file_history_menu_items(state),
        HitTarget::FileHistoryToolbar(crate::hit_test::FileHistoryToolbarButton::BranchScope) => {
            menus::file_history_scope_menu_items(state)
        }
        HitTarget::AnnotateLine { .. } | HitTarget::AnnotateArea | HitTarget::AnnotateDiffArea => {
            menus::annotate_menu_items(state)
        }
        HitTarget::BranchTreeNode { row: idx, .. } => {
            let idx = *idx;
            let node = state
                .log
                .branches
                .rows
                .get(idx)
                .map(|r| &state.log.branches.model.nodes[r.node]);
            let branch_name = node
                .and_then(|n| n.ref_name.clone())
                .unwrap_or_else(|| "HEAD".to_string());
            let is_leaf = node.is_some_and(|n| n.is_leaf());
            let check = |on: bool| if on { "✓" } else { " " };
            let settings = &state.log.branches.settings;
            let mut items = match node.map(|n| (n.kind, n.ref_name.clone())) {
                Some((jbgit_core::BranchNodeKind::Leaf(kind), Some(name))) => {
                    let mut b = menus::branch_menu_items(state, &name, kind);
                    if !b.is_empty() {
                        b.push(ContextMenuItem::separator());
                    }
                    b
                }
                Some((jbgit_core::BranchNodeKind::Leaf(jbgit_core::RefKind::Head), None)) => {
                    let mut b = menus::branch_menu_items(state, "", jbgit_core::RefKind::Head);
                    b.push(ContextMenuItem::separator());
                    b
                }
                Some((
                    jbgit_core::BranchNodeKind::Category(jbgit_core::BranchCategory::Remote)
                    | jbgit_core::BranchNodeKind::RemoteGroup,
                    _,
                )) => {
                    let group = node
                        .filter(|n| n.kind == jbgit_core::BranchNodeKind::RemoteGroup)
                        .map(|n| n.label.clone());
                    let mut b = menus::remote_group_menu_items(state, group.as_deref());
                    b.push(ContextMenuItem::separator());
                    b
                }
                _ => Vec::new(),
            };
            let i18n = &state.i18n;
            // A search forces all matching paths open, regardless of saved folds.
            if state.log.branches.query.trim().is_empty()
                && let Some(node) = node
                && let Some(open) = state.log.branches.rows.get(idx).and_then(|r| r.expanded)
            {
                items.insert(
                    0,
                    ContextMenuItem::run(
                        i18n.t(if open {
                            "menu.branch.collapse_group"
                        } else {
                            "menu.branch.expand_group"
                        }),
                        None,
                        None,
                        vec![Action::BranchesExpand {
                            key: node.key.clone(),
                            expand: !open,
                        }],
                    ),
                );
            }
            let nav_sc = catalog::shortcut_for_action(
                state,
                &[KeymapScope::Branch],
                &KeyAction::NavigateBranch,
            );
            let refresh_sc =
                catalog::shortcut_for_action(state, &[KeymapScope::Global], &KeyAction::Refresh);
            items.push(ContextMenuItem::run(
                i18n.t("menu.branch.cleanup_branches"),
                None,
                None,
                vec![Action::OpenBranchCleanup],
            ));
            let multi_sc = catalog::shortcut_for_action(
                state,
                &[KeymapScope::Branch],
                &KeyAction::ToggleBranchRowSelection,
            );
            items.push(ContextMenuItem::run(
                i18n.t("menu.branch.toggle_multi"),
                None,
                multi_sc.as_deref(),
                vec![Action::BranchesToggleMulti(idx)],
            ));
            let filter_label = if is_leaf && state.log.branches.multi.is_empty() {
                i18n.t_fmt("menu.branch.show_only_branch", &[("name", &branch_name)])
            } else {
                i18n.t("menu.branch.show_only_branches").to_string()
            };
            let filter_sc = catalog::shortcut_for_action(
                state,
                &[KeymapScope::Branch, KeymapScope::Global],
                &KeyAction::Confirm,
            );
            items.push(ContextMenuItem::run(
                filter_label,
                Some('s'),
                filter_sc.as_deref(),
                vec![Action::BranchesApplyFilter],
            ));
            if is_leaf {
                items.push(ContextMenuItem::run(
                    i18n.t("menu.branch.navigate_to_tip"),
                    Some('i'),
                    nav_sc.as_deref(),
                    vec![Action::BranchesNavigate],
                ));
                items.push(ContextMenuItem::run(
                    i18n.t_fmt("menu.branch.log_branch", &[("name", &branch_name)]),
                    None,
                    None,
                    vec![Action::RunCliProbe(vec![
                        "log".into(),
                        "-n".into(),
                        "10".into(),
                        "--oneline".into(),
                        branch_name,
                    ])],
                ));
            }
            items.push(ContextMenuItem::submenu(
                i18n.t("menu.branch.view_options"),
                Some('v'),
                vec![
                    ContextMenuItem::run(
                        format!(
                            "{} {}",
                            check(settings.options.group_by_directory),
                            i18n.t("menu.branch.opt_group_by_dir")
                        ),
                        Some('d'),
                        None,
                        vec![Action::BranchesToggleGroupByDir],
                    ),
                    ContextMenuItem::run(
                        format!(
                            "{} {}",
                            check(settings.options.show_tags),
                            i18n.t("menu.branch.opt_show_tags")
                        ),
                        Some('t'),
                        None,
                        vec![Action::BranchesToggleShowTags],
                    ),
                    ContextMenuItem::run(
                        format!(
                            "{} {}",
                            check(settings.navigate_on_select),
                            i18n.t("menu.branch.opt_nav_on_select")
                        ),
                        Some('n'),
                        None,
                        vec![Action::BranchesToggleNavigateOnSelect],
                    ),
                ],
            ));
            items.push(ContextMenuItem::run(
                i18n.t("menu.branch.refresh_repo"),
                Some('h'),
                refresh_sc.as_deref(),
                vec![Action::RefreshAll],
            ));
            items
        }
        HitTarget::ChangesTreeNode { node_id, .. } => {
            stage_tree_context_menu_items(state, node_id.0 as usize)
        }
        HitTarget::Pane(PaneId::CommitChangesTree) => stage_empty_tree_context_menu_items(state),
        HitTarget::ConsoleCommandRow { .. } | HitTarget::Pane(PaneId::ConsoleCommandList) => {
            probe_submenu_items(state)
        }
        _ => return None,
    };
    Some(items)
}

pub(crate) fn probe_submenu_items(state: &AppState) -> Vec<ContextMenuItem> {
    let i18n = &state.i18n;
    vec![
        ContextMenuItem::run(
            i18n.t("menu.stage.probe_status"),
            Some('s'),
            menus::active_shortcut(state, &KeyAction::GitStatusProbe).as_deref(),
            vec![crate::keymap::actions::git_status_probe_action()],
        ),
        ContextMenuItem::run(
            i18n.t("menu.stage.probe_branch"),
            Some('b'),
            None,
            vec![Action::RunCliProbe(vec!["branch".into(), "-vv".into()])],
        ),
        ContextMenuItem::run(
            i18n.t("menu.stage.probe_log"),
            Some('l'),
            None,
            vec![Action::RunCliProbe(vec![
                "log".into(),
                "-n".into(),
                "10".into(),
                "--oneline".into(),
            ])],
        ),
    ]
}

fn short_of_row(state: &AppState, row: usize) -> String {
    state
        .log_commit_at(row)
        .map(|c| c.oid.short())
        .unwrap_or_default()
}

/// Synthesizes the hit target + anchor for the keyboard menu trigger: the
/// selected row of the focused pane, anchored right of its centre.
pub fn keyboard_menu_target(state: &AppState) -> Option<(HitTarget, (u16, u16))> {
    let pick = |pred: &dyn Fn(&HitTarget) -> bool| -> Option<(HitTarget, Rect)> {
        state
            .hit_registry
            .find(|t| pred(t))
            .map(|r| (r.target.clone(), r.rect))
    };
    let found = match state.focused_pane {
        PaneId::LogCommitTable => {
            let sel = menus::log_menu_row(state);
            pick(
                &|t| matches!(t, HitTarget::CommitTableRow { visible_row, .. } if *visible_row == sel),
            )
            .or_else(|| pick(&|t| matches!(t, HitTarget::Pane(PaneId::LogCommitTable))))
        }
        PaneId::LogBranchesTree => {
            state.repo_snapshot.as_ref()?;
            let rect = crate::views::log::log_branches_menu_area(state)?;
            let branches = &state.log.branches;
            let sel = branches.selected;
            let row = branches.rows.get(sel)?;
            branches.model.nodes.get(row.node)?;
            let target = HitTarget::BranchTreeNode {
                pane: PaneId::LogBranchesTree,
                node_id: jbgit_core::BranchTreeNodeId(u32::try_from(row.node).ok()?),
                row: sel,
            };
            // Keep the normal row anchor when present. A batched End / tab
            // switch can select a valid row before the hit registry is redrawn.
            Some(
                pick(&|t| *t == target)
                    .filter(|(_, hit)| hit.intersection(rect) == *hit)
                    .unwrap_or((target, Rect::new(rect.x, rect.y + 1, rect.width, 1))),
            )
        }
        PaneId::CommitChangesTree => {
            let sel = state.stage_workbench.selected_idx() as u32;
            pick(&|t| matches!(t, HitTarget::ChangesTreeNode { node_id, .. } if node_id.0 == sel))
                .or_else(|| pick(&|t| matches!(t, HitTarget::Pane(PaneId::CommitChangesTree))))
        }
        PaneId::CommitDiffPreview => {
            let sel = state.stage_workbench.diff_cursor_row();
            pick(&|t| matches!(t, HitTarget::StageDiffLine { row_idx } if *row_idx == sel))
                .or_else(|| pick(&|t| matches!(t, HitTarget::Pane(PaneId::CommitDiffPreview))))
        }
        PaneId::LogChangesTree => {
            let sel = state.log.details.changes.selected;
            pick(&|t| matches!(t, HitTarget::LogChangeRow { idx } if *idx == sel))
                .or_else(|| pick(&|t| matches!(t, HitTarget::Pane(PaneId::LogChangesTree))))
        }
        PaneId::LogDetailsDiff => pick(&|t| matches!(t, HitTarget::DiffArea))
            .or_else(|| pick(&|t| matches!(t, HitTarget::Pane(PaneId::LogDetailsDiff)))),
        PaneId::StashList => {
            let sel = state.stash.selected();
            pick(&|t| matches!(t, HitTarget::StashRow(i) if *i == sel))
                .or_else(|| pick(&|t| matches!(t, HitTarget::Pane(PaneId::StashList))))
        }
        PaneId::StashDiffPreview => {
            pick(&|t| matches!(t, HitTarget::Pane(PaneId::StashDiffPreview)))
        }
        PaneId::ConsoleCommandList => {
            let sel = state.console.selected_idx();
            pick(&|t| matches!(t, HitTarget::ConsoleCommandRow { idx } if *idx == sel))
                .or_else(|| pick(&|t| matches!(t, HitTarget::Pane(PaneId::ConsoleCommandList))))
        }
        _ => None,
    };
    // A tab switch and menu key can arrive in one input batch before the new
    // tab has painted. The two permanent list panes have model-backed menus;
    // use the terminal for placement only, never a stale row from another tab.
    let (target, rect) = found.or(match state.focused_pane {
        pane @ (PaneId::ConsoleCommandList | PaneId::LogCommitTable) => {
            Some((HitTarget::Pane(pane), state.terminal_area))
        }
        _ => None,
    })?;
    let x = rect.x + ((u32::from(rect.width) * 2 / 3) as u16).min(rect.width.saturating_sub(1));
    Some((target, (x, rect.y)))
}

/// `[⚙ Presentation]` menu (`Vcs.Log.PresentationSettings`).
pub fn presentation_menu_items(state: &AppState) -> Vec<ContextMenuItem> {
    use jbgit_core::graph::SortType;
    let check = |on: bool| if on { "✓" } else { " " };
    let p = &state.log.presentation;
    let o = &state.log.graph.options;
    let i18n = &state.i18n;
    let item =
        |on: bool, key: &str, mnemonic: char, shortcut: Option<&str>, t: PresentationToggle| {
            ContextMenuItem::run(
                format!("{} {}", check(on), i18n.t(key)),
                Some(mnemonic),
                shortcut,
                vec![Action::TogglePresentation(t)],
            )
        };
    vec![
        item(
            p.compact_refs,
            "presentation.compact_refs",
            'c',
            None,
            PresentationToggle::CompactRefs,
        ),
        item(
            p.show_tag_names,
            "presentation.show_tag_names",
            't',
            None,
            PresentationToggle::ShowTagNames,
        ),
        item(
            p.align_labels_right,
            "presentation.align_labels_right",
            'g',
            None,
            PresentationToggle::AlignLabelsRight,
        ),
        item(
            o.show_long_edges,
            "presentation.show_long_edges",
            'l',
            None,
            PresentationToggle::ShowLongEdges,
        ),
        item(
            o.sort_type == SortType::IntelliSort,
            "presentation.intelli_sort",
            'i',
            None,
            PresentationToggle::IntelliSort,
        ),
        item(
            o.linear_bek,
            "presentation.linear_bek",
            'n',
            None,
            PresentationToggle::LinearBek,
        ),
        item(
            o.first_parent_only,
            "presentation.first_parent_only",
            'f',
            None,
            PresentationToggle::FirstParentOnly,
        ),
        ContextMenuItem::run(
            format!(
                "{} {}",
                check(state.log.filter.spec.no_merges),
                i18n.t("filter.no_merges")
            ),
            Some('x'),
            None,
            vec![Action::ToggleNoMergesFilter],
        ),
        ContextMenuItem::separator(),
        item(
            p.highlight_current_branch,
            "presentation.highlight_current_branch",
            'b',
            None,
            PresentationToggle::HighlightCurrentBranch,
        ),
        item(
            p.highlight_my_commits,
            "presentation.highlight_my_commits",
            'y',
            None,
            PresentationToggle::HighlightMyCommits,
        ),
        item(
            p.highlight_merges,
            "presentation.highlight_merges",
            'm',
            None,
            PresentationToggle::HighlightMerges,
        ),
        item(
            p.highlight_cherry_picked,
            "presentation.highlight_cherry_picked",
            'p',
            None,
            PresentationToggle::HighlightCherryPicked,
        ),
        ContextMenuItem::separator(),
        item(
            p.show_author_column,
            "presentation.show_author_column",
            'w',
            None,
            PresentationToggle::ShowAuthorColumn,
        ),
        item(
            p.show_date_column,
            "presentation.show_date_column",
            'd',
            None,
            PresentationToggle::ShowDateColumn,
        ),
        item(
            p.show_hash_column,
            "presentation.show_hash_column",
            'h',
            None,
            PresentationToggle::ShowHashColumn,
        ),
        item(
            p.show_signature_column,
            "presentation.show_signature_column",
            's',
            None,
            PresentationToggle::ShowSignatureColumn,
        ),
        item(
            p.relative_dates,
            "presentation.relative_dates",
            'r',
            None,
            PresentationToggle::RelativeDates,
        ),
        item(
            p.use_author_date,
            "presentation.use_author_date",
            'u',
            None,
            PresentationToggle::UseAuthorDate,
        ),
        item(
            p.show_only_affected_changes,
            "presentation.show_only_affected_changes",
            'a',
            None,
            PresentationToggle::ShowOnlyAffectedChanges,
        ),
        ContextMenuItem::separator(),
        // Shortcuts live in `?` help; a shortcut column would widen this
        // cascading menu past the room left of its parent.
        ContextMenuItem::from_command(
            i18n.t("presentation.collapse_all"),
            Some('o'),
            None,
            catalog::graph_collapse_all(state),
        ),
        ContextMenuItem::from_command(
            i18n.t("presentation.expand_all"),
            Some('e'),
            None,
            catalog::graph_expand_all(state),
        ),
        ContextMenuItem::separator(),
        ContextMenuItem::submenu(
            i18n.t_fmt(
                "presentation.graph_renderer",
                &[(
                    "mode",
                    i18n.graph_renderer_label(state.log.graph_renderer.mode()),
                )],
            ),
            None,
            GraphRendererMode::ALL
                .into_iter()
                .map(|mode| {
                    let on = state.log.graph_renderer.mode() == mode;
                    ContextMenuItem::run(
                        format!(
                            "{} {}",
                            if on { "●" } else { "○" },
                            i18n.graph_renderer_label(mode)
                        ),
                        mode.label().chars().next().map(|c| c.to_ascii_lowercase()),
                        (mode == state.log.graph_renderer.mode().next()).then_some("F8"),
                        vec![Action::SetGraphRenderer(mode)],
                    )
                })
                .collect(),
        ),
    ]
}
