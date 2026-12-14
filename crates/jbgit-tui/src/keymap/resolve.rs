//! Keymap conflict, shadowing, and display-key resolution for footer hints.

use crossterm::event::{KeyCode, KeyEvent};

use crate::app::AppState;
use crate::config::{KeyBindingConfig, KeymapConfig, KeymapScope};

use super::actions::{captures_binding, is_branch_speed_search_char};
use super::{KeyAction, KeySequence};

/// Choose a single-stroke binding the caller has verified against its input
/// router. Modal/text scopes can consume the key before the workspace keymap.
pub(crate) fn routed_hint_key(
    keymap: &KeymapConfig,
    scopes: &[KeymapScope],
    actions: &[KeyAction],
    mut routes_as_expected: impl FnMut(KeyEvent) -> bool,
) -> Option<String> {
    [Some(true), None].into_iter().find_map(|visibility| {
        scopes
            .iter()
            .flat_map(|&scope| keymap.bindings_for(scope))
            .filter(|b| b.show_hint == visibility && actions.contains(&b.run))
            .find_map(|b| {
                let [stroke] = b.parsed_seq()?.strokes.as_slice() else {
                    return None;
                };
                routes_as_expected(stroke.as_event())
                    .then(|| b.display_key())
                    .flatten()
                    .map(str::to_owned)
            })
    })
}

pub(crate) struct KeyResolveCtx<'a> {
    pub state: &'a AppState,
    pub filter_speed_search: bool,
    pub editor_only: bool,
    pub claimed_keys: &'a [KeySequence],
}

pub(crate) fn is_speed_search_captured(seq: &KeySequence, filter_speed_search: bool) -> bool {
    filter_speed_search
        && seq.strokes.first().is_some_and(|s| {
            !s.ctrl
                && !s.alt
                && matches!(s.code, KeyCode::Char(c) if is_branch_speed_search_char(c))
        })
}

fn seqs_conflict(a: &KeySequence, b: &KeySequence) -> bool {
    let n = a.strokes.len().min(b.strokes.len());
    n > 0 && a.strokes[..n] == b.strokes[..n]
}

fn has_earlier_conflict(
    earlier: &[KeyBindingConfig],
    seq: &KeySequence,
    ctx: &KeyResolveCtx<'_>,
    target_run: &KeyAction,
) -> bool {
    earlier.iter().any(|prev| {
        prev.run != *target_run
            && captures_binding(prev, ctx.state)
            && prev.parsed_seq().is_some_and(|prev_seq| {
                (!ctx.editor_only || prev_seq.starts_with_editor_chord())
                    && !is_speed_search_captured(prev_seq, ctx.filter_speed_search)
                    && seqs_conflict(prev_seq, seq)
            })
    })
}

fn is_candidate_usable(
    ctx: &KeyResolveCtx<'_>,
    scopes: &[KeymapScope],
    start_scope_idx: usize,
    scope_idx: usize,
    binding_idx: usize,
    seq: &KeySequence,
    target_run: &KeyAction,
) -> bool {
    if (ctx.editor_only && !seq.starts_with_editor_chord())
        || is_speed_search_captured(seq, ctx.filter_speed_search)
        || ctx.claimed_keys.iter().any(|c| seqs_conflict(c, seq))
    {
        return false;
    }

    if super::catalog::captures_log_direction(ctx.state, target_run) {
        // Unlike generic hint conflicts, a noop consumes exactly its key
        // (but does not hide longer chords in the same scope). Ask the
        // matcher about each prefix and the final action.
        let events: Vec<_> = seq.strokes.iter().map(|s| s.as_event()).collect();
        let reaches = events
            .iter()
            .all(|key| crate::input::keyboard::workspace_key_reaches_keymap(key, ctx.state));
        if !reaches
            || events.iter().skip(1).any(|key| {
                ctx.state.config.keymap.matches_action_in_scopes(
                    &[KeymapScope::Global],
                    key,
                    &KeyAction::Cancel,
                )
            })
            || (1..events.len()).any(|n| {
                !matches!(
                    super::check_scopes(&events[..n], ctx.state),
                    super::MatchResult::Prefix
                )
            })
            || !matches!(
                super::check_scopes(&events, ctx.state),
                super::MatchResult::Exact(b) if &b.run == target_run && b.show_hint != Some(false)
            )
        {
            return false;
        }
    }

    let km = &ctx.state.config.keymap;
    let cur_bindings = km.bindings_for(scopes[scope_idx]);
    super::actions::binding_in_context(&cur_bindings[binding_idx], ctx.state)
        && !scopes[start_scope_idx..scope_idx]
            .iter()
            .any(|&s| has_earlier_conflict(km.bindings_for(s), seq, ctx, target_run))
        && !has_earlier_conflict(&cur_bindings[..binding_idx], seq, ctx, target_run)
}

fn resolve_key_from(
    ctx: &KeyResolveCtx<'_>,
    scopes: &[KeymapScope],
    start_scope_idx: usize,
    scope_idx: usize,
    binding_idx: usize,
    binding: &KeyBindingConfig,
) -> Option<String> {
    if let Some(seq) = binding.parsed_seq()
        && is_candidate_usable(
            ctx,
            scopes,
            start_scope_idx,
            scope_idx,
            binding_idx,
            seq,
            &binding.run,
        )
    {
        return binding.display_key().map(ToString::to_string);
    }

    let km = &ctx.state.config.keymap;
    for (rel_idx, &fb_scope) in scopes[scope_idx..].iter().enumerate() {
        let fb_scope_idx = scope_idx + rel_idx;
        for (fb_idx, fb) in km.bindings_for(fb_scope).iter().enumerate() {
            if fb.run != binding.run || fb.show_hint == Some(false) {
                continue;
            }
            if let Some(alt_seq) = fb.parsed_seq()
                && is_candidate_usable(
                    ctx,
                    scopes,
                    start_scope_idx,
                    fb_scope_idx,
                    fb_idx,
                    alt_seq,
                    &fb.run,
                )
            {
                return fb.display_key().map(ToString::to_string);
            }
        }
    }

    None
}

/// Resolves the best display key string for `binding`, falling back to surviving aliases
/// of the same action across `scopes[scope_idx..]` when the primary key is shadowed.
pub(crate) fn resolve_key_in_scopes(
    ctx: &KeyResolveCtx<'_>,
    scopes: &[KeymapScope],
    scope_idx: usize,
    binding_idx: usize,
    binding: &KeyBindingConfig,
) -> Option<String> {
    resolve_key_from(ctx, scopes, scope_idx, scope_idx, binding_idx, binding)
}

fn resolve_action_shortcut_with_start(
    state: &AppState,
    scopes: &[KeymapScope],
    action: &KeyAction,
    shadow_from_start: bool,
) -> Option<String> {
    let ctx = KeyResolveCtx {
        state,
        filter_speed_search: false,
        editor_only: false,
        claimed_keys: &[],
    };
    let km = &state.config.keymap;
    for (scope_idx, &scope) in scopes.iter().enumerate() {
        let start_scope_idx = if shadow_from_start { 0 } else { scope_idx };
        for (binding_idx, binding) in km.bindings_for(scope).iter().enumerate() {
            if binding.run == *action
                && let Some(key) = resolve_key_from(
                    &ctx,
                    scopes,
                    start_scope_idx,
                    scope_idx,
                    binding_idx,
                    binding,
                )
            {
                return Some(key);
            }
        }
    }
    None
}

/// Resolves the active display key for `action` across `scopes`, checking intra-scope
/// shadowing and surviving aliases across lower-priority scopes.
pub(crate) fn resolve_action_shortcut(
    state: &AppState,
    scopes: &[KeymapScope],
    action: &KeyAction,
) -> Option<String> {
    resolve_action_shortcut_with_start(state, scopes, action, false)
}

/// Resolves the active display key for `action` across an active scope stack `scopes`,
/// respecting shadowing from all higher-priority scopes (`scopes[0..scope_idx]`).
pub(crate) fn resolve_shadowed_action_shortcut(
    state: &AppState,
    scopes: &[KeymapScope],
    action: &KeyAction,
) -> Option<String> {
    resolve_action_shortcut_with_start(state, scopes, action, true)
}

/// Resolves all unshadowed display keys for `action` across `scopes` (checking
/// higher-priority scope shadowing, `noop` overrides, and `preferred_scopes` order).
pub(crate) fn resolve_all_action_shortcuts(
    state: &AppState,
    active_scopes: &[KeymapScope],
    preferred_scopes: &[KeymapScope],
    action: &KeyAction,
) -> Vec<String> {
    let ctx = KeyResolveCtx {
        state,
        filter_speed_search: false,
        editor_only: false,
        claimed_keys: &[],
    };
    let mut combined = active_scopes.to_vec();
    for &s in preferred_scopes {
        if !combined.contains(&s) {
            combined.push(s);
        }
    }
    let km = &state.config.keymap;
    let mut out = Vec::new();
    for &pref in preferred_scopes {
        let Some(scope_idx) = combined.iter().position(|&s| s == pref) else {
            continue;
        };
        for (binding_idx, binding) in km.bindings_for(pref).iter().enumerate() {
            if binding.run == *action
                && let Some(seq) = binding.parsed_seq()
                && is_candidate_usable(&ctx, &combined, 0, scope_idx, binding_idx, seq, action)
                && let Some(disp) = binding.display_key()
                && !out.iter().any(|existing| existing == disp)
            {
                out.push(disp.to_string());
            }
        }
    }
    if out.is_empty()
        && let Some(primary) = resolve_action_shortcut(state, &combined, action)
    {
        out.push(primary);
    }
    out
}

pub(crate) fn push_unique_seq(out: &mut Vec<KeySequence>, seq: &KeySequence) {
    if !out.contains(seq) {
        out.push(seq.clone());
    }
}

pub(crate) fn collect_claimed_keys(
    bindings: &[KeyBindingConfig],
    state: &AppState,
    filter_speed_search: bool,
    claimed: &mut Vec<KeySequence>,
    mut non_global_claimed: Option<&mut Vec<KeySequence>>,
) {
    for b in bindings {
        if captures_binding(b, state)
            && let Some(seq) = b.parsed_seq()
            && !is_speed_search_captured(seq, filter_speed_search)
        {
            push_unique_seq(claimed, seq);
            if let Some(ng) = non_global_claimed.as_deref_mut() {
                push_unique_seq(ng, seq);
            }
        }
    }
}
