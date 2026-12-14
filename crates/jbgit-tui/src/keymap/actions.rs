//! Typed keymap scope resolution and sequence matching (command specs live in [`super::catalog`]).

use crossterm::event::{KeyCode, KeyEvent};
use jbgit_core::{PaneId, WorkspaceTab};
use jbgit_engine::StageDiffSide;

use crate::app::{Action, AppState};
use crate::config::keymap_config::{KeyBindingConfig, KeymapScope};

pub use super::catalog::{execute_action, is_action_applicable};
use super::{KEY_CHORD_WINDOW, KeyAction, KeySequence, MatchResult, match_bindings_filtered};

pub fn git_status_probe_action() -> Action {
    Action::RunCliProbe(vec!["status".into(), "--short".into(), "--branch".into()])
}

pub fn is_branch_speed_search_char(c: char) -> bool {
    (c.is_alphabetic() || matches!(c, '-' | '_' | '/' | '0' | '5'..='9')) && c != 'J'
}

pub fn is_amend_diff(state: &AppState) -> bool {
    state
        .stage_workbench
        .current_diff_key()
        .is_some_and(|k| k.side == StageDiffSide::AmendCommit)
}

pub fn is_log_diff_zoomed(state: &AppState) -> bool {
    state.active_tab == WorkspaceTab::Log && state.log.details.diff.zoomed
}

pub fn is_diff_focused(state: &AppState) -> bool {
    match state.active_tab {
        WorkspaceTab::Log => {
            state.log.details.diff.zoomed
                || (state.focused_pane == PaneId::LogDetailsDiff && state.log_diff_is_visible())
        }
        WorkspaceTab::Commit => state.focused_pane == PaneId::CommitDiffPreview,
        WorkspaceTab::Stash => state.focused_pane == PaneId::StashDiffPreview,
        WorkspaceTab::Console => false,
    }
}

/// Ordered list of keymap scopes active for the current tab/focus (highest priority first).
pub fn scopes_for_context(state: &AppState) -> Vec<KeymapScope> {
    let mut scopes = Vec::with_capacity(4);
    if is_diff_focused(state) {
        scopes.push(KeymapScope::Diff);
    }
    if !is_log_diff_zoomed(state) {
        match state.active_tab {
            WorkspaceTab::Log => {
                if state.focused_pane == PaneId::LogBranchesTree {
                    scopes.push(KeymapScope::Branch);
                } else if state.focused_pane == PaneId::LogChangesTree {
                    scopes.push(KeymapScope::LogChanges);
                }
                scopes.push(KeymapScope::Log);
            }
            WorkspaceTab::Commit => scopes.push(KeymapScope::Commit),
            WorkspaceTab::Stash => scopes.push(KeymapScope::Stash),
            WorkspaceTab::Console => scopes.push(KeymapScope::Console),
        }
        scopes.push(KeymapScope::Global);
    }
    scopes
}

/// Whether matching this action should consume its binding even if executing it
/// does nothing. Keep no-op directions out of executable hints and palette.
pub(super) fn captures_binding(binding: &KeyBindingConfig, state: &AppState) -> bool {
    binding_in_context(binding, state)
        && (super::catalog::captures_log_direction(state, &binding.run)
            || is_action_applicable(&binding.run, state))
}

pub(super) fn binding_in_context(binding: &KeyBindingConfig, state: &AppState) -> bool {
    !binding.stock_diff_arrow || state.active_tab != WorkspaceTab::Log || is_log_diff_zoomed(state)
}

pub fn check_scopes_filtered<'a, F>(
    events: &[KeyEvent],
    state: &'a AppState,
    mut extra_allow: F,
) -> MatchResult<'a>
where
    F: FnMut(&KeyBindingConfig) -> bool,
{
    let keymap = &state.config.keymap;
    let scopes = scopes_for_context(state);

    for scope in scopes {
        match match_bindings_filtered(keymap.bindings_for(scope), events, |b| {
            captures_binding(b, state) && extra_allow(b)
        }) {
            MatchResult::None => {}
            other => return other,
        }
    }

    if is_log_diff_zoomed(state) {
        let global_match = match_bindings_filtered(&keymap.global.key_bindings, events, |b| {
            matches!(
                b.run,
                KeyAction::Quit
                    | KeyAction::ForceQuit
                    | KeyAction::Help
                    | KeyAction::Cancel
                    | KeyAction::PageDown
                    | KeyAction::PageUp
                    | KeyAction::DiffPageDown
            ) && extra_allow(b)
        });
        if !matches!(global_match, MatchResult::None) {
            return global_match;
        }
        return match_bindings_filtered(&keymap.log.key_bindings, events, |b| {
            b.run == KeyAction::SwapCompareDirection
                && is_action_applicable(&b.run, state)
                && extra_allow(b)
        });
    }

    MatchResult::None
}

pub fn check_scopes<'a>(events: &[KeyEvent], state: &'a AppState) -> MatchResult<'a> {
    check_scopes_filtered(events, state, |_| true)
}

fn route_dynamic_inner<F>(
    key: &KeyEvent,
    state: &AppState,
    mut extra_allow: F,
) -> Option<Vec<Action>>
where
    F: FnMut(&KeyBindingConfig) -> bool,
{
    let expired = state
        .pending_key_at
        .is_some_and(|t| t.elapsed() > KEY_CHORD_WINDOW);
    let active_pending: &[KeyEvent] = if expired { &[] } else { &state.pending_keys };
    let had_pending = !state.pending_keys.is_empty();

    if !active_pending.is_empty()
        && state.config.keymap.matches_action_in_scopes(
            &[KeymapScope::Global],
            key,
            &KeyAction::Cancel,
        )
    {
        return Some(vec![Action::ClearPendingKeySequence]);
    }

    let mut candidate = active_pending.to_vec();
    candidate.push(*key);

    let finish_exact = |run: &KeyAction| -> Option<Vec<Action>> {
        // An explicit `noop` unbinding stopped the scope walk: report "no keymap
        // action" so the caller's permitted non-shortcut fallback (e.g. text
        // insertion) applies instead of a lower-priority scope binding.
        if *run == KeyAction::Noop {
            return None;
        }
        let mut actions = execute_action(run, state)?;
        if had_pending {
            actions.insert(0, Action::ClearPendingKeySequence);
        }
        Some(actions)
    };

    match check_scopes_filtered(&candidate, state, &mut extra_allow) {
        MatchResult::Exact(binding) => finish_exact(&binding.run),
        MatchResult::Prefix => Some(vec![Action::SetPendingKeySequence(candidate)]),
        MatchResult::None => {
            if candidate.len() > 1 {
                let single = vec![*key];
                match check_scopes_filtered(&single, state, &mut extra_allow) {
                    MatchResult::Exact(binding) => finish_exact(&binding.run),
                    MatchResult::Prefix => Some(vec![Action::SetPendingKeySequence(single)]),
                    MatchResult::None => None,
                }
            } else {
                None
            }
        }
    }
}

/// Routes an incoming key through the user-configured keymap rules (pure read).
pub fn route_dynamic_key(key: &KeyEvent, state: &AppState) -> Option<Vec<Action>> {
    route_dynamic_inner(key, state, |_| true)
}

/// Routes only non-typing modifier/function/tab chords when inside `CommitMessageEditor`
/// so plain character typing is never swallowed while user-remapped shortcuts still work.
pub fn route_editor_dynamic_key(key: &KeyEvent, state: &AppState) -> Option<Vec<Action>> {
    if state.pending_keys.is_empty() {
        let is_chord = key.modifiers.intersects(
            crossterm::event::KeyModifiers::CONTROL | crossterm::event::KeyModifiers::ALT,
        ) || matches!(key.code, KeyCode::Tab | KeyCode::BackTab | KeyCode::F(_));
        if !is_chord {
            return None;
        }
    }
    route_dynamic_inner(key, state, |b| {
        b.parsed_seq()
            .is_some_and(KeySequence::starts_with_editor_chord)
    })
}
