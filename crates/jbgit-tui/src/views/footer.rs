//! Dynamic footer bar layout, status overrides, and hint pill rendering.

use jbgit_core::{Oid, PaneId, WorkspaceTab};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::app::{Action, AppState, DiffScope, ModalLayer, Notification, RenderContext};
use crate::config::KeymapScope;
use crate::hit_test::{GraphHitKind, HitTarget};
use crate::input::menus::{ContextMenuKeyHint, context_menu_key_hint};
use crate::keymap::actions::{is_action_applicable, is_amend_diff};
use crate::keymap::catalog::{self, ContextMode};
use crate::keymap::resolve::{
    KeyResolveCtx, collect_claimed_keys, resolve_key_in_scopes, routed_hint_key,
};
use crate::keymap::{KeyAction, KeySequence, scopes_for_context};
use crate::views::truncate_to_width;

enum FooterOverride<'a> {
    MenuDisabled {
        label: &'a str,
        reason: &'a str,
    },
    Notification(&'a Notification),
    GraphArrow {
        target_row: usize,
        target_oid: Oid,
        is_down: bool,
    },
}

fn active_footer_override<'a>(
    state: &'a AppState,
    hover_target: Option<&'a HitTarget>,
) -> Option<FooterOverride<'a>> {
    if let Some(ModalLayer::ContextMenu {
        items, selected, ..
    }) = state.modal_stack.last()
        && let Some(item) = items.get(*selected)
        && let Some(reason) = item.disabled_reason.as_deref()
    {
        return Some(FooterOverride::MenuDisabled {
            label: &item.label,
            reason,
        });
    }
    if !state.modal_stack.is_empty() {
        return None;
    }
    if let Some(n) = state.notification.as_ref() {
        return Some(FooterOverride::Notification(n));
    }
    if let Some(HitTarget::GraphPrintElement {
        kind:
            GraphHitKind::Arrow {
                target_row,
                target_oid,
                is_down,
                ..
            },
        ..
    }) = hover_target
    {
        return Some(FooterOverride::GraphArrow {
            target_row: *target_row,
            target_oid: *target_oid,
            is_down: *is_down,
        });
    }
    None
}

enum FooterPlanKind {
    Empty,
    Override,
    Dynamic {
        hints: FooterHints,
        rows: Vec<Vec<usize>>,
        hidden: usize,
    },
}

pub struct FooterRenderPlan {
    pub height: u16,
    kind: FooterPlanKind,
}

pub fn plan_footer_bar(
    state: &AppState,
    width: u16,
    max_height: u16,
    hover_target: Option<&HitTarget>,
) -> FooterRenderPlan {
    if max_height == 0 || width == 0 {
        return FooterRenderPlan {
            height: 0,
            kind: FooterPlanKind::Empty,
        };
    }
    if active_footer_override(state, hover_target).is_some() {
        return FooterRenderPlan {
            height: 1,
            kind: FooterPlanKind::Override,
        };
    }
    let configured = state.config.keymap.footer_max_lines;
    if configured == 0 {
        return FooterRenderPlan {
            height: 0,
            kind: FooterPlanKind::Empty,
        };
    }
    let cap = configured.min(max_height) as usize;
    let mut hints = collect_footer_hints(state);
    let help_w = hints
        .help
        .as_ref()
        .map_or(0, FooterPill::help_display_width);
    let needs_overflow = 1
        + help_w
        + hints
            .pills
            .iter()
            .map(FooterPill::display_width)
            .sum::<usize>()
        > width as usize;
    if cap == 1 && needs_overflow {
        // Fit the real entry, return and operations menu ahead of secondary
        // actions when one line cannot display everything. No column cutoff.
        hints.pills.sort_by_key(|pill| pill.priority);
    }
    let (rows, hidden) =
        layout_footer_pills(&hints.pills, hints.help.as_ref(), width as usize, cap);
    let height = (rows.len() as u16).max(1).min(max_height);
    FooterRenderPlan {
        height,
        kind: FooterPlanKind::Dynamic {
            hints,
            rows,
            hidden,
        },
    }
}

pub fn render_footer_bar_with_plan(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    plan: &FooterRenderPlan,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    match active_footer_override(state, ctx.hover_target) {
        Some(FooterOverride::MenuDisabled { label, reason }) => {
            let close = menu_close_key(state).map(|key| {
                format!(
                    "  {key}  {} ",
                    state.i18n.t("view.footer.pill.close_overlay")
                )
            });
            let width = area.width as usize;
            let close = close
                .filter(|suffix| suffix.width() + 3 <= width)
                .unwrap_or_default();
            let text = truncate_to_width(&format!(" ⊘ {label}: {reason}"), width - close.width());
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(text, Style::default().fg(ctx.theme.status_untracked)),
                    Span::styled(close, Style::default().fg(ctx.theme.fg_bright)),
                ]))
                .style(Style::default().bg(ctx.theme.bg_panel)),
                area,
            );
        }
        Some(FooterOverride::Notification(n)) => {
            render_notification_footer(frame, area, state, ctx, n);
        }
        Some(FooterOverride::GraphArrow {
            target_row,
            target_oid,
            is_down,
        }) => {
            render_graph_arrow_footer(frame, area, state, ctx, target_row, target_oid, is_down);
        }
        None => match &plan.kind {
            FooterPlanKind::Dynamic {
                hints,
                rows,
                hidden,
            } => render_dynamic_footer_hints_from_plan(frame, area, ctx, hints, rows, *hidden),
            FooterPlanKind::Empty | FooterPlanKind::Override => {}
        },
    }
}

fn render_notification_footer(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    n: &Notification,
) {
    let icon = if n.is_error { "✕" } else { "✔" };
    let color = if n.is_error {
        ctx.theme.status_conflicted
    } else {
        ctx.theme.status_added
    };
    let action = n.action.as_ref().map(|(l, _)| format!(" [{l}] "));
    let dismiss = " ✕ ";
    let km = &state.config.keymap;
    let dismiss_key = km.hint_key(
        &[KeymapScope::Notification],
        &KeyAction::NotificationDismiss,
    );
    let hint = if n.action.is_some() {
        let action_key = km.hint_key(
            &[KeymapScope::Notification],
            &KeyAction::NotificationActivate,
        );
        state.i18n.t_fmt(
            "view.header.notification_hint",
            &[("action_key", &action_key), ("dismiss_key", &dismiss_key)],
        )
    } else {
        state.i18n.t_fmt(
            "view.header.notification_dismiss_hint",
            &[("dismiss_key", &dismiss_key)],
        )
    };
    let right_w = action.as_ref().map_or(0, |a| a.width() + 1) + dismiss.width() + 1 + hint.width();
    let text = truncate_to_width(
        &format!(" {icon} {}", n.text),
        (area.width as usize).saturating_sub(right_w),
    );
    let mut spans = vec![Span::styled(text.clone(), Style::default().fg(color))];
    let mut x = area.x + text.width() as u16;
    if let Some(a) = action {
        spans.push(Span::raw(" "));
        x += 1;
        let w = a.width() as u16;
        spans.push(Span::styled(
            a,
            Style::default()
                .fg(ctx.theme.fg_bright)
                .bg(ctx.theme.border_focused)
                .add_modifier(Modifier::BOLD),
        ));
        ctx.hit_registry
            .register(Rect::new(x, area.y, w, 1), 6, HitTarget::NotificationAction);
        x += w;
    }
    spans.push(Span::raw(" "));
    x += 1;
    spans.push(Span::styled(
        dismiss,
        Style::default().fg(ctx.theme.fg_muted),
    ));
    ctx.hit_registry.register(
        Rect::new(x, area.y, dismiss.width() as u16, 1),
        6,
        HitTarget::NotificationDismiss,
    );
    spans.push(Span::styled(hint, Style::default().fg(ctx.theme.fg_muted)));
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(ctx.theme.bg_panel)),
        area,
    );
}

fn render_graph_arrow_footer(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &RenderContext<'_>,
    target_row: usize,
    target_oid: Oid,
    is_down: bool,
) {
    let g = &ctx.glyph_mode.symbols().graph;
    let arrow = if is_down { g.arrow_down } else { g.arrow_up };
    let dir_label = if is_down {
        state.i18n.t("view.footer.arrow_parent")
    } else {
        state.i18n.t("view.footer.arrow_child")
    };
    let target_subj = state
        .log_commit_at(target_row)
        .map(|c| c.subject.as_str())
        .unwrap_or("");
    let prefix = state.i18n.t_fmt(
        "view.footer.arrow_jump_prefix",
        &[("arrow", arrow), ("dir", dir_label)],
    );
    let short = target_oid.short();
    let back_key = crate::keymap::catalog::shortcut_for_action(
        state,
        &[KeymapScope::Log, KeymapScope::Global],
        &KeyAction::NavLogBack,
    );
    let suffix = match back_key.as_deref() {
        Some(key) => state
            .i18n
            .t_fmt("view.footer.arrow_jump_suffix", &[("key", key)]),
        None => state
            .i18n
            .t("view.footer.arrow_jump_suffix_no_key")
            .to_string(),
    };
    let subj_budget =
        (area.width as usize).saturating_sub(prefix.width() + short.width() + 2 + suffix.width());
    let line = Line::from(vec![
        Span::styled(prefix, Style::default().fg(ctx.theme.fg_muted)),
        Span::styled(short, Style::default().fg(ctx.theme.fg_accent_link)),
        Span::styled(
            format!("  {}", truncate_to_width(target_subj, subj_budget)),
            Style::default().fg(ctx.theme.fg_bright),
        ),
        Span::styled(suffix, Style::default().fg(ctx.theme.fg_muted)),
    ]);
    frame.render_widget(
        Paragraph::new(line).style(Style::default().bg(ctx.theme.bg_panel)),
        area,
    );
}

struct RawPill {
    action: Option<KeyAction>,
    key: String,
    label: String,
    emphasized: bool,
}

struct FooterPill {
    key: String,
    label: String,
    emphasized: bool,
    priority: u8,
}

impl FooterPill {
    fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            emphasized: false,
            priority: 2,
        }
    }

    fn from_raw(pill: RawPill) -> Self {
        let priority = match pill.action {
            Some(
                KeyAction::Confirm
                | KeyAction::Cancel
                | KeyAction::NavLeft
                | KeyAction::NavRight
                | KeyAction::ZoomDiff,
            ) => 0,
            Some(KeyAction::ContextMenu) => 1,
            Some(
                KeyAction::DiscardChanges
                | KeyAction::RollbackSelection
                | KeyAction::ToggleAmend
                | KeyAction::DeleteBranch
                | KeyAction::StashDrop
                | KeyAction::StashApply
                | KeyAction::StashPop,
            ) => 3,
            _ => 2,
        };
        Self {
            key: pill.key,
            label: pill.label,
            emphasized: pill.emphasized,
            priority,
        }
    }

    fn key_badge(&self) -> String {
        format!(" {} ", self.key)
    }

    fn label_text(&self) -> String {
        format!(" {}  ", self.label)
    }

    fn display_width(&self) -> usize {
        self.key_badge().width() + self.label_text().width()
    }

    fn help_label_text(&self) -> String {
        format!(" {} ", self.label)
    }

    fn help_display_width(&self) -> usize {
        self.key_badge().width() + self.help_label_text().width()
    }
}

struct FooterHints {
    pills: Vec<FooterPill>,
    help: Option<FooterPill>,
}

fn overflow_badge(hidden: usize) -> String {
    format!(" +{hidden} ")
}

fn overflow_display_width(hidden: usize) -> usize {
    if hidden > 0 {
        overflow_badge(hidden).width() + 1
    } else {
        0
    }
}

fn resolve_help_pill(
    state: &AppState,
    filter_speed_search: bool,
    claimed_keys: &[KeySequence],
) -> Option<FooterPill> {
    if !is_action_applicable(&KeyAction::Help, state) {
        return None;
    }
    let ctx = KeyResolveCtx {
        state,
        filter_speed_search,
        editor_only: false,
        claimed_keys,
    };
    let global_scopes = [KeymapScope::Global];
    let global_bindings = state.config.keymap.bindings_for(KeymapScope::Global);
    for (idx, b) in global_bindings.iter().enumerate() {
        if b.run == KeyAction::Help
            && b.show_hint == Some(true)
            && let Some(k) = resolve_key_in_scopes(&ctx, &global_scopes, 0, idx, b)
        {
            return Some(FooterPill::new(
                k,
                state.i18n.t("view.footer.pill.help").to_string(),
            ));
        }
    }
    None
}

fn fuse_pair(
    pills: &mut Vec<RawPill>,
    first_action: KeyAction,
    second_action: KeyAction,
    merged_label: String,
) {
    let Some(i) = pills
        .iter()
        .position(|p| p.action.as_ref() == Some(&first_action))
    else {
        return;
    };
    let Some(j) = pills
        .iter()
        .position(|p| p.action.as_ref() == Some(&second_action))
    else {
        return;
    };
    let keep = i.min(j);
    let drop = i.max(j);
    let combined_key = format!("{}/{}", pills[i].key, pills[j].key);
    pills[keep] = RawPill {
        action: None,
        key: combined_key,
        label: merged_label,
        emphasized: false,
    };
    pills.remove(drop);
}

fn merge_paired_pills(mut raw: Vec<RawPill>, state: &AppState) -> Vec<FooterPill> {
    fuse_pair(
        &mut raw,
        KeyAction::PrevHunk,
        KeyAction::NextHunk,
        state.i18n.t("view.footer.pill.hunk").to_string(),
    );
    fuse_pair(
        &mut raw,
        KeyAction::PrevFile,
        KeyAction::NextFile,
        state.i18n.t("view.footer.pill.file").to_string(),
    );
    fuse_pair(
        &mut raw,
        KeyAction::PrevCommit,
        KeyAction::NextCommit,
        state.i18n.t("view.footer.pill.commit").to_string(),
    );
    fuse_pair(
        &mut raw,
        KeyAction::PageDownHalf,
        KeyAction::PageUpHalf,
        state.i18n.t("view.footer.pill.page").to_string(),
    );
    fuse_pair(
        &mut raw,
        KeyAction::GotoTop,
        KeyAction::GotoBottom,
        state.i18n.t("view.footer.pill.top_bottom").to_string(),
    );
    raw.into_iter().map(FooterPill::from_raw).collect()
}

fn should_display_scope_pill(state: &AppState, scope: KeymapScope, run: &KeyAction) -> bool {
    match scope {
        KeymapScope::Global => match run {
            KeyAction::ToggleBranchesPopup | KeyAction::GitPull => {
                state.active_tab == WorkspaceTab::Log
                    && state.focused_pane == PaneId::LogCommitTable
            }
            KeyAction::GitPush => {
                (state.active_tab == WorkspaceTab::Log
                    && state.focused_pane == PaneId::LogCommitTable)
                    || (state.active_tab == WorkspaceTab::Commit
                        && state.focused_pane == PaneId::CommitChangesTree)
            }
            _ => true,
        },
        KeymapScope::Diff
            if state.active_tab == WorkspaceTab::Commit
                && state.focused_pane == PaneId::CommitDiffPreview
                && !is_amend_diff(state) =>
        {
            !matches!(run, KeyAction::DiffSearch | KeyAction::ToggleSideBySide)
        }
        _ => true,
    }
}

fn resolve_raw_pill(
    ctx: &KeyResolveCtx<'_>,
    scopes: &[KeymapScope],
    scope_idx: usize,
    binding_idx: usize,
    binding: &crate::config::KeyBindingConfig,
) -> Option<RawPill> {
    let key_disp = if binding.run == KeyAction::ContextMenu {
        catalog::workspace_hint_key(ctx.state, KeyAction::ContextMenu)
    } else {
        resolve_key_in_scopes(ctx, scopes, scope_idx, binding_idx, binding)
    };
    key_disp.map(|key_disp| RawPill {
        action: Some(binding.run.clone()),
        key: key_disp,
        label: catalog::footer_pill_label(ctx.state, &binding.run, binding.desc.as_deref()),
        emphasized: false,
    })
}

fn collect_explicit_action_pill(
    ctx: &KeyResolveCtx<'_>,
    scopes: &[KeymapScope],
    scope_idx: usize,
    target_run: &KeyAction,
    seen_actions: &mut Vec<KeyAction>,
) -> Option<RawPill> {
    if seen_actions.contains(target_run) || !is_action_applicable(target_run, ctx.state) {
        return None;
    }
    let bindings = ctx.state.config.keymap.bindings_for(scopes[scope_idx]);
    for (idx, b) in bindings.iter().enumerate() {
        if &b.run != target_run {
            continue;
        }
        if b.show_hint == Some(false) {
            seen_actions.push(target_run.clone());
            return None;
        }
        if let Some(pill) = resolve_raw_pill(ctx, scopes, scope_idx, idx, b) {
            seen_actions.push(target_run.clone());
            return Some(pill);
        }
    }
    None
}

fn collect_scope_pills(
    ctx: &KeyResolveCtx<'_>,
    scopes: &[KeymapScope],
    scope_idx: usize,
    skip_help: bool,
    seen_actions: &mut Vec<KeyAction>,
    raw_pills: &mut Vec<RawPill>,
) {
    let scope = scopes[scope_idx];
    let bindings = ctx.state.config.keymap.bindings_for(scope);
    for (idx, b) in bindings.iter().enumerate() {
        if b.show_hint != Some(true)
            || (skip_help && b.run == KeyAction::Help)
            || seen_actions.contains(&b.run)
            || !is_action_applicable(&b.run, ctx.state)
            || !should_display_scope_pill(ctx.state, scope, &b.run)
        {
            continue;
        }
        if let Some(pill) = resolve_raw_pill(ctx, scopes, scope_idx, idx, b) {
            raw_pills.push(pill);
            seen_actions.push(b.run.clone());
        }
    }
}

fn add_compare_hint(state: &AppState, seen: &mut Vec<KeyAction>, pills: &mut Vec<RawPill>) {
    if state.active_tab == WorkspaceTab::Log {
        seen.push(KeyAction::SwapCompareDirection);
        if let Some(hint) = catalog::compare_direction_hint(state) {
            pills.push(RawPill {
                action: hint.action,
                key: hint.key,
                label: hint.label,
                emphasized: false,
            });
        }
    }
}

fn menu_hint_key(
    state: &AppState,
    actions: &[KeyAction],
    kind: ContextMenuKeyHint,
) -> Option<String> {
    routed_hint_key(
        &state.config.keymap,
        &[KeymapScope::Menu, KeymapScope::Modal],
        actions,
        |key| context_menu_key_hint(&key, state) == Some(kind),
    )
}

fn menu_close_key(state: &AppState) -> Option<String> {
    menu_hint_key(
        state,
        &[KeyAction::Cancel, KeyAction::NavLeft],
        ContextMenuKeyHint::Close,
    )
}

fn foreground_footer_hints(state: &AppState) -> Option<FooterHints> {
    use KeyAction::*;
    let layer = state.modal_stack.last()?;
    let mut pills = Vec::new();
    let mut add = |key, label| {
        if let Some(key) = key {
            pills.push(FooterPill::new(key, state.i18n.t(label)));
        }
    };
    match layer {
        ModalLayer::ContextMenu { .. } => {
            add(menu_close_key(state), "view.footer.pill.close_overlay");
            add(
                menu_hint_key(
                    state,
                    &[Confirm, ModalToggle, NavRight],
                    ContextMenuKeyHint::Choose,
                ),
                "view.footer.pill.choose_option",
            );
            let moving = |run| menu_hint_key(state, &[run], ContextMenuKeyHint::Move);
            add(
                hint_pair(moving(CursorUp), moving(CursorDown)),
                "view.footer.pill.move_option",
            );
        }
        ModalLayer::Dialog(dialog) => {
            use crate::dialogs::{Dialog, DialogKey};
            let km = &state.config.keymap;
            let is_routed = |key| {
                matches!(
                    crate::input::route_key(key, state).as_slice(),
                    [Action::DialogKey(_)]
                )
            };
            let cancel = routed_hint_key(
                km,
                &[KeymapScope::TextInput, KeymapScope::Modal],
                &[TextCancel, Cancel],
                |key| is_routed(key) && crate::dialogs::is_dialog_cancel_key(km, &key),
            );
            let back = matches!(dialog.as_ref(), Dialog::RebaseTodo(todo) if todo.show_diff);
            add(
                cancel,
                if back {
                    "view.footer.pill.back"
                } else {
                    "view.footer.pill.cancel"
                },
            );
            if let Dialog::Choice(choice) = dialog.as_ref() {
                let shortcut = |runs: &[KeyAction], confirm| {
                    routed_hint_key(
                        km,
                        &[KeymapScope::Dialog, KeymapScope::Modal],
                        runs,
                        |key| {
                            if !is_routed(key) {
                                return false;
                            }
                            let mut probe = Dialog::Choice(choice.clone());
                            match crate::dialogs::route_dialog_key(
                                &mut probe,
                                &key,
                                &state.i18n,
                                km,
                            ) {
                                DialogKey::Confirm => confirm && !choice.options.is_empty(),
                                DialogKey::Redraw => !confirm && choice.options.len() > 1,
                                _ => false,
                            }
                        },
                    )
                };
                add(
                    shortcut(&[Confirm], true),
                    "view.footer.pill.confirm_selection",
                );
                let prev = shortcut(&[CursorUp, NavLeft, FocusPrev], false);
                let next = shortcut(&[CursorDown, NavRight, FocusNext], false);
                add(hint_pair(prev, next), "view.footer.pill.move_option");
            }
        }
        // Tool overlays render their own controls. Never echo shortcuts for the
        // workspace pane underneath an overlay that's consuming those keys.
        _ => {}
    }
    Some(FooterHints { pills, help: None })
}

fn hint_pair(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) if first != second => Some(format!("{first}/{second}")),
        (first, second) => first.or(second),
    }
}

fn workspace_search_input_hints(state: &AppState) -> Option<FooterHints> {
    use crate::input::keyboard::{log_speed_search_input_active, workspace_diff_search_input};
    use KeyAction::*;
    let diff = workspace_diff_search_input(state);
    let log_editing =
        catalog::context_mode(state) == ContextMode::Normal && log_speed_search_input_active(state);
    if diff.is_none() && !log_editing {
        return None;
    }
    let stroke = |action, accepts: fn(&Action, Option<DiffScope>) -> bool| {
        routed_hint_key(
            &state.config.keymap,
            &[KeymapScope::TextInput],
            &[action],
            |key| matches!(crate::input::route_key(key, state).as_slice(), [routed] if accepts(routed, diff)),
        )
    };
    let close = stroke(TextCancel, |action, diff| match action {
        Action::LogSpeedSearchClose => diff.is_none(),
        Action::DiffSearchClose(scope) => diff == Some(*scope),
        _ => false,
    });
    let done = stroke(TextConfirm, |action, diff| match action {
        Action::LogSpeedSearchConfirm => diff.is_none(),
        Action::DiffSearchConfirm(scope) => diff == Some(*scope),
        _ => false,
    });
    let prev = stroke(TextMoveUp, |action, diff| match action {
        Action::LogSpeedSearchStep { forward: false, .. } => diff.is_none(),
        Action::DiffSearchJump {
            scope, delta: -1, ..
        } => diff == Some(*scope),
        _ => false,
    });
    let next = stroke(TextMoveDown, |action, diff| match action {
        Action::LogSpeedSearchStep { forward: true, .. } => diff.is_none(),
        Action::DiffSearchJump {
            scope, delta: 1, ..
        } => diff == Some(*scope),
        _ => false,
    });
    let pills = [
        (close, "view.footer.pill.cancel_search"),
        (done, "view.footer.pill.search_done"),
        (hint_pair(prev, next), "view.footer.pill.search_matches"),
    ]
    .into_iter()
    .filter_map(|(key, label)| Some(FooterPill::new(key?, state.i18n.t(label))))
    .collect();
    Some(FooterHints { pills, help: None })
}

fn collect_footer_hints(state: &AppState) -> FooterHints {
    if let Some(hints) =
        foreground_footer_hints(state).or_else(|| workspace_search_input_hints(state))
    {
        return hints;
    }
    let km = &state.config.keymap;
    let t = |k: &str| state.i18n.t(k).to_string();

    match catalog::context_mode(state) {
        ContextMode::FilterTextEditing => {
            return FooterHints {
                pills: catalog::filter_editing_hints(state)
                    .into_iter()
                    .map(|h| FooterPill::new(h.key, h.label))
                    .collect(),
                help: None,
            };
        }
        ContextMode::FilterBarNav => {
            return FooterHints {
                pills: catalog::filter_bar_nav_hints(state)
                    .into_iter()
                    .map(|h| FooterPill::new(h.key, h.label))
                    .collect(),
                help: None,
            };
        }
        ContextMode::BranchSpeedSearch => {
            return FooterHints {
                pills: catalog::branch_speed_search_hints(state)
                    .into_iter()
                    .map(|h| FooterPill::new(h.key, h.label))
                    .collect(),
                help: None,
            };
        }
        ContextMode::ZoomedDiff => {
            let diff_scopes = [KeymapScope::Diff];
            let mut claimed_keys = Vec::new();
            let mut seen_actions = vec![KeyAction::Cancel];
            let mut raw_pills = Vec::new();
            add_compare_hint(state, &mut seen_actions, &mut raw_pills);
            let ctx = KeyResolveCtx {
                state,
                filter_speed_search: false,
                editor_only: false,
                claimed_keys: &claimed_keys,
            };
            collect_scope_pills(
                &ctx,
                &diff_scopes,
                0,
                false,
                &mut seen_actions,
                &mut raw_pills,
            );
            if let Some(wrap_pill) = collect_explicit_action_pill(
                &ctx,
                &diff_scopes,
                0,
                &KeyAction::ToggleDiffSoftWrap,
                &mut seen_actions,
            ) {
                let zoom_pos = raw_pills
                    .iter()
                    .position(|pill| pill.action == Some(KeyAction::ZoomDiff));
                raw_pills.insert(zoom_pos.unwrap_or(raw_pills.len()), wrap_pill);
            }
            let scopes = [KeymapScope::Diff, KeymapScope::Global];
            let exits_zoom = |run| {
                routed_hint_key(km, &scopes, &[run], |key| {
                    matches!(
                        crate::input::route_key(key, state).as_slice(),
                        [Action::ZoomDiff(false)]
                    )
                })
            };
            let zoom_pos = raw_pills
                .iter()
                .position(|pill| pill.action == Some(KeyAction::ZoomDiff));
            let zoom_key = hint_pair(
                exits_zoom(KeyAction::ZoomDiff),
                exits_zoom(KeyAction::Cancel),
            );
            match (zoom_pos, zoom_key) {
                (Some(pos), Some(key)) => raw_pills[pos].key = key,
                (Some(pos), None) => {
                    raw_pills.remove(pos);
                }
                (None, Some(key)) => raw_pills.push(RawPill {
                    action: Some(KeyAction::ZoomDiff),
                    key,
                    label: t("view.footer.pill.exit_zoom"),
                    emphasized: false,
                }),
                (None, None) => {}
            }
            if let Some(key) = routed_hint_key(km, &scopes, &[KeyAction::Cancel], |key| {
                matches!(
                    crate::input::route_key(key, state).as_slice(),
                    [Action::DiffSearchClose(DiffScope::Log)]
                )
            }) {
                raw_pills.push(RawPill {
                    action: Some(KeyAction::Cancel),
                    key,
                    label: t("view.footer.pill.cancel_search"),
                    emphasized: false,
                });
            }
            collect_claimed_keys(
                km.bindings_for(KeymapScope::Diff),
                state,
                false,
                &mut claimed_keys,
                None,
            );
            return FooterHints {
                pills: merge_paired_pills(raw_pills, state),
                help: resolve_help_pill(state, false, &claimed_keys),
            };
        }
        ContextMode::CommitEditor { editing_author } => {
            let commit_scopes = [KeymapScope::Commit];
            let mut seen_actions = Vec::new();
            let mut raw_pills = Vec::new();
            let esc_hint = catalog::commit_editor_structural_hints(state, editing_author);
            let esc_label = if editing_author {
                esc_hint.label
            } else {
                t("view.footer.pill.exit_edit")
            };
            raw_pills.push(RawPill {
                action: None,
                key: esc_hint.key,
                label: esc_label,
                emphasized: true,
            });

            let ctx = KeyResolveCtx {
                state,
                filter_speed_search: false,
                editor_only: true,
                claimed_keys: &[],
            };
            collect_scope_pills(
                &ctx,
                &commit_scopes,
                0,
                false,
                &mut seen_actions,
                &mut raw_pills,
            );

            return FooterHints {
                pills: merge_paired_pills(raw_pills, state),
                help: None,
            };
        }
        ContextMode::Normal => {}
    }

    let shadow_scopes = scopes_for_context(state);
    let in_branch_tree =
        state.active_tab == WorkspaceTab::Log && state.focused_pane == PaneId::LogBranchesTree;
    let in_log_changes =
        state.active_tab == WorkspaceTab::Log && state.focused_pane == PaneId::LogChangesTree;
    let in_log_diff = state.active_tab == WorkspaceTab::Log
        && state.focused_pane == PaneId::LogDetailsDiff
        && state.log_diff_is_visible();
    let in_log_details_only = state.active_tab == WorkspaceTab::Log
        && state.focused_pane == PaneId::LogDetailsDiff
        && !state.log_diff_is_visible();
    let in_commit_diff =
        state.active_tab == WorkspaceTab::Commit && state.focused_pane == PaneId::CommitDiffPreview;
    let in_stash_diff =
        state.active_tab == WorkspaceTab::Stash && state.focused_pane == PaneId::StashDiffPreview;
    let in_console_output = state.active_tab == WorkspaceTab::Console
        && state.focused_pane == PaneId::ConsoleOutputDetail;
    let filter_speed_search = in_branch_tree && km.tree_speed_search;
    let structural = catalog::normal_structural_hints(state);
    let mut after_primary_lit = structural.after_primary;

    let mut claimed_keys: Vec<KeySequence> = Vec::new();
    let mut non_global_claimed_keys: Vec<KeySequence> = Vec::new();
    let mut seen_actions: Vec<KeyAction> = structural
        .leading
        .iter()
        .chain(after_primary_lit.iter())
        .filter_map(|hint| hint.action.clone())
        .collect();
    let mut raw_pills: Vec<RawPill> = Vec::new();

    // The table's priority-aware hints own both directions. If neither an
    // override nor a default reaches a visible neighbor, don't advertise a
    // generic alias that the real input router would consume elsewhere.
    if state.active_tab == WorkspaceTab::Log
        && state.focused_pane == PaneId::LogCommitTable
        && state.modal_stack.is_empty()
    {
        seen_actions.extend([KeyAction::NavLeft, KeyAction::NavRight]);
    }

    for lead in structural
        .leading
        .into_iter()
        .chain(catalog::log_table_hints(state))
    {
        raw_pills.push(RawPill {
            action: lead.action,
            key: lead.key,
            label: lead.label,
            emphasized: false,
        });
    }

    if in_log_details_only {
        seen_actions.push(KeyAction::Confirm);
        if let Some(key) = routed_hint_key(km, &shadow_scopes, &[KeyAction::Confirm], |key| {
            matches!(
                crate::input::route_key(key, state).as_slice(),
                [Action::OpenCommitLinks]
            )
        }) {
            raw_pills.push(RawPill {
                action: Some(KeyAction::Confirm),
                key,
                label: t("view.footer.pill.commit_links"),
                emphasized: false,
            });
        }
    }
    add_compare_hint(state, &mut seen_actions, &mut raw_pills);
    for (scope_idx, &scope) in shadow_scopes.iter().enumerate() {
        let bindings = km.bindings_for(scope);
        let suppress_parent_scope = (scope == KeymapScope::Log
            && (in_branch_tree || in_log_changes || in_log_diff))
            || (scope == KeymapScope::Commit && in_commit_diff)
            || (scope == KeymapScope::Stash && in_stash_diff);

        if !suppress_parent_scope {
            let ctx = KeyResolveCtx {
                state,
                filter_speed_search,
                editor_only: false,
                claimed_keys: &claimed_keys,
            };
            if in_log_details_only && scope == KeymapScope::Log {
                for action in [
                    KeyAction::MaximizeCommitMessage,
                    KeyAction::CompareOrDiff,
                    KeyAction::CopyHash,
                ] {
                    if let Some(pill) = collect_explicit_action_pill(
                        &ctx,
                        &shadow_scopes,
                        scope_idx,
                        &action,
                        &mut seen_actions,
                    ) {
                        raw_pills.push(pill);
                    }
                }
            } else {
                collect_scope_pills(
                    &ctx,
                    &shadow_scopes,
                    scope_idx,
                    true,
                    &mut seen_actions,
                    &mut raw_pills,
                );
                if in_console_output && scope == KeymapScope::Console {
                    for action in [KeyAction::GotoTop, KeyAction::GotoBottom] {
                        if let Some(pill) = collect_explicit_action_pill(
                            &ctx,
                            &shadow_scopes,
                            scope_idx,
                            &action,
                            &mut seen_actions,
                        ) {
                            raw_pills.push(pill);
                        }
                    }
                }
            }

            // Prevent lower-priority scopes from re-advertising an action explicitly hidden here.
            for b in bindings {
                if b.show_hint == Some(false)
                    && is_action_applicable(&b.run, state)
                    && !seen_actions.contains(&b.run)
                {
                    seen_actions.push(b.run.clone());
                }
            }

            if let Some(lit) = after_primary_lit.take() {
                raw_pills.push(RawPill {
                    action: lit.action,
                    key: lit.key,
                    label: lit.label,
                    emphasized: false,
                });
            }
        }

        let ng = (scope != KeymapScope::Global).then_some(&mut non_global_claimed_keys);
        collect_claimed_keys(bindings, state, filter_speed_search, &mut claimed_keys, ng);
    }

    FooterHints {
        pills: merge_paired_pills(raw_pills, state),
        help: resolve_help_pill(state, filter_speed_search, &non_global_claimed_keys),
    }
}

fn layout_footer_pills(
    pills: &[FooterPill],
    help_pill: Option<&FooterPill>,
    total_w: usize,
    max_lines: usize,
) -> (Vec<Vec<usize>>, usize) {
    if max_lines == 0 {
        return (Vec::new(), pills.len());
    }

    let help_w = help_pill.map_or(0, FooterPill::help_display_width);
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut idx = 0usize;

    for line_idx in 0..max_lines {
        let is_last_allowed = line_idx + 1 == max_lines;
        let rem = pills.len() - idx;

        if is_last_allowed {
            let mut best_k = 0usize;
            for k in (0..=rem).rev() {
                let used_k = 1
                    + (0..k)
                        .map(|j| pills[idx + j].display_width())
                        .sum::<usize>();
                let hidden = rem - k;
                if used_k + overflow_display_width(hidden) + help_w <= total_w {
                    best_k = k;
                    break;
                }
            }
            rows.push((idx..idx + best_k).collect());
            return (rows, rem - best_k);
        }

        let all_used = 1
            + (idx..pills.len())
                .map(|i| pills[i].display_width())
                .sum::<usize>();
        if all_used + help_w <= total_w {
            rows.push((idx..pills.len()).collect());
            return (rows, 0);
        }

        let mut row = Vec::new();
        let mut used = 1usize;
        while idx < pills.len() {
            let w = pills[idx].display_width();
            if used + w <= total_w {
                used += w;
                row.push(idx);
                idx += 1;
            } else if row.is_empty() {
                row.push(idx);
                idx += 1;
                break;
            } else {
                break;
            }
        }
        rows.push(row);

        if idx == pills.len() && help_pill.is_none() {
            return (rows, 0);
        }
    }

    (rows, pills.len() - idx)
}

fn render_dynamic_footer_hints_from_plan(
    frame: &mut Frame<'_>,
    area: Rect,
    ctx: &RenderContext<'_>,
    hints: &FooterHints,
    rows: &[Vec<usize>],
    hidden: usize,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let total_w = area.width as usize;
    let visible_rows = rows.len().min(area.height as usize);

    let pill_badge_style = Style::default()
        .bg(ctx.theme.bg_elevated)
        .fg(ctx.theme.fg_bright)
        .add_modifier(Modifier::BOLD);
    let pill_label_style = Style::default()
        .bg(ctx.theme.bg_panel)
        .fg(ctx.theme.fg_muted);
    let emphasized_badge_style = Style::default()
        .bg(ctx.theme.border_focused)
        .fg(ctx.theme.fg_bright)
        .add_modifier(Modifier::BOLD);
    let emphasized_label_style = Style::default()
        .bg(ctx.theme.bg_panel)
        .fg(ctx.theme.fg_bright)
        .add_modifier(Modifier::BOLD);

    let mut lines: Vec<Line<'static>> = Vec::with_capacity(visible_rows);

    for (row_idx, pill_indices) in rows.iter().take(visible_rows).enumerate() {
        let is_last_row = row_idx + 1 == visible_rows;
        let mut spans: Vec<Span<'static>> = Vec::new();
        spans.push(Span::styled(" ", pill_label_style));
        let mut used_w = 1usize;

        for &pill_idx in pill_indices {
            let pill = &hints.pills[pill_idx];
            used_w += pill.display_width();
            let (badge_style, label_style) = if pill.emphasized {
                (emphasized_badge_style, emphasized_label_style)
            } else {
                (pill_badge_style, pill_label_style)
            };
            spans.push(Span::styled(pill.key_badge(), badge_style));
            spans.push(Span::styled(pill.label_text(), label_style));
        }

        if is_last_row && hidden > 0 {
            let ow = overflow_display_width(hidden);
            if used_w + ow <= total_w {
                used_w += ow;
                spans.push(Span::styled(
                    overflow_badge(hidden),
                    Style::default()
                        .bg(ctx.theme.bg_elevated)
                        .fg(ctx.theme.fg_muted),
                ));
                spans.push(Span::styled(" ", pill_label_style));
            }
        }

        if is_last_row && let Some(help) = &hints.help {
            let help_w = help.help_display_width();
            if used_w + help_w <= total_w {
                let gap = total_w.saturating_sub(used_w + help_w);
                if gap > 0 {
                    spans.push(Span::styled(" ".repeat(gap), pill_label_style));
                }
                spans.push(Span::styled(
                    help.key_badge(),
                    Style::default()
                        .bg(ctx.theme.bg_elevated)
                        .fg(ctx.theme.fg_accent_link)
                        .add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled(help.help_label_text(), pill_label_style));
            }
        }

        lines.push(Line::from(spans));
    }

    let footer = Paragraph::new(lines).style(Style::default().bg(ctx.theme.bg_panel));
    frame.render_widget(footer, area);
}
