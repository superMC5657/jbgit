use jbgit_core::word_diff;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, PopupKind, RenderContext};
use crate::hit_test::HitTarget;
use crate::keymap::{KeyAction, help::shortcuts_help_hint};
use crate::log_view::FilterField;
use crate::syntax::{DiffLineRenderOptions, wrap_diff_line_spans_opts, wrapped_line_row_count};
use crate::views::palette_preview::render_palette_preview;
use crate::views::truncate_to_width;

use super::truncate_display_width;

#[allow(clippy::too_many_arguments)]
pub(super) fn render_floating_popup(
    frame: &mut Frame<'_>,
    screen: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    kind: PopupKind,
    query: &str,
    selected: usize,
    selection_touched: bool,
    z: u8,
) {
    if kind == PopupKind::BranchesQuickView {
        crate::branches_popup::render_branches_popup(frame, screen, state, ctx, query, selected, z);
        return;
    }
    let (max_w, max_h) = match kind {
        PopupKind::PalettePreview => (100, 38),
        PopupKind::ShortcutsHelp => (90, 38),
        PopupKind::GoToRevision => (64, 7),
        PopupKind::ChooseParent | PopupKind::ChooseChild => (84, 14),
        PopupKind::CommitHistory => (76, 18),
        _ => (64, 18),
    };
    let title = match kind {
        PopupKind::ShortcutsHelp => {
            let t = ctx.i18n.map_or("Shortcuts & Command Palette", |i| {
                i.t("help.shortcuts_title")
            });
            format!(" {t} ")
        }
        PopupKind::BranchesQuickView => format!(" {} ", ctx.t("view.branches_popup.title")),
        PopupKind::PalettePreview => ctx.t("popup.palette_title").to_string(),
        PopupKind::FilterEditor(field) => {
            let field_name = ctx
                .i18n
                .map_or(field.title(), |i| i.filter_field_title(field));
            ctx.t_fmt("popup.filter_by", &[("field", field_name)])
        }
        PopupKind::GoToRevision => ctx.t("popup.goto_title").to_string(),
        PopupKind::ChooseParent => {
            ctx.t_hints("popup.choose_parent_title", &popup_input_hints(ctx))
        }
        PopupKind::ChooseChild => ctx.t_hints("popup.choose_child_title", &popup_input_hints(ctx)),
        PopupKind::CommitHistory => {
            ctx.t_hints("popup.commit_history_title", &popup_input_hints(ctx))
        }
    };

    let inner = render_centered_popup_box(frame, screen, ctx, max_w, max_h, title, z);

    match kind {
        PopupKind::PalettePreview => render_palette_preview(frame, inner, ctx),
        PopupKind::ShortcutsHelp => {
            render_shortcuts_help_popup(frame, inner, state, ctx, query, selected, z);
        }
        PopupKind::FilterEditor(field) => {
            render_filter_editor_popup(
                frame,
                inner,
                state,
                ctx,
                field,
                query,
                selected,
                selection_touched,
                z,
            );
        }
        PopupKind::GoToRevision => render_goto_revision_popup(frame, inner, state, ctx, query),
        PopupKind::ChooseParent => {
            render_choose_adjacent_popup(frame, inner, state, ctx, true, selected);
        }
        PopupKind::ChooseChild => {
            render_choose_adjacent_popup(frame, inner, state, ctx, false, selected);
        }
        PopupKind::BranchesQuickView => {}
        PopupKind::CommitHistory => {
            render_commit_history_popup(frame, inner, state, ctx, query, selected);
        }
    }
}

fn render_centered_popup_box(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    max_w: u16,
    max_h: u16,
    title: String,
    z: u8,
) -> Rect {
    let width = screen.width.min(max_w);
    let height = screen.height.min(max_h);
    let x = screen
        .x
        .saturating_add(screen.width.saturating_sub(width) / 2);
    let y = screen
        .y
        .saturating_add(screen.height.saturating_sub(height) / 2);
    let rect = Rect::new(x, y, width, height);

    crate::views::clear_modal_overlay(frame, rect);
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(ctx.theme.fg_bright)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(ctx.theme.border_focused))
        .style(Style::default().bg(ctx.theme.bg_elevated));

    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    ctx.hit_registry
        .register(rect, z + 1, HitTarget::DialogBody);
    inner
}

pub(super) fn render_three_way_inspector_modal(
    frame: &mut Frame<'_>,
    screen: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    range_idx: Option<usize>,
    offset: usize,
    z: u8,
) {
    let title = ctx.t("popup.three_way_title").to_string();
    let inner = render_centered_popup_box(frame, screen, ctx, 84, 22, title, z);
    let mut lines = Vec::new();
    let (local, staged, head);
    if let Some(diff) = state.stage_workbench.current_diff()
        && let Some(range) = state.stage_workbench.three_way_range_for_popup(range_idx)
    {
        local = diff.tracker.local_doc.slice_display(range.local_range);
        staged = diff.tracker.staged_doc.slice_display(range.staged_range);
        head = diff.tracker.vcs_doc.slice_display(range.vcs_range);
        let theme = ctx.theme;
        for (title, color, word_bg, rows, a, b) in [
            (
                "popup.three_way_worktree",
                theme.status_added,
                theme.diff_add_word_bg,
                &local,
                &staged,
                &head,
            ),
            (
                "popup.three_way_staged",
                theme.status_modified,
                theme.diff_mod_bg,
                &staged,
                &head,
                &local,
            ),
            (
                "popup.three_way_head",
                theme.fg_muted,
                theme.diff_del_word_bg,
                &head,
                &staged,
                &local,
            ),
        ] {
            lines.push(ReadOnlyLine::plain(
                format!("── {} ──", ctx.t(title)),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ));
            if rows.is_empty() {
                lines.push(ReadOnlyLine::plain(
                    ctx.t("popup.three_way_empty").to_owned(),
                    Style::default().fg(theme.fg_muted),
                ));
            }
            for (i, text) in rows.iter().enumerate() {
                lines.push(ReadOnlyLine {
                    text: text.as_str().into(),
                    style: Style::default().fg(theme.fg_primary),
                    compare: [a.get(i), b.get(i)],
                    word_bg: Some(word_bg),
                });
            }
        }
    } else {
        lines.push(ReadOnlyLine::plain(
            ctx.t("popup.three_way_hint").to_owned(),
            Style::default().fg(ctx.theme.fg_muted),
        ));
    }
    render_read_only_rows(frame, inner, ctx, offset, &lines);
}

pub(super) fn render_hook_error_modal(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    output: &str,
    offset: usize,
    z: u8,
) {
    let title = ctx.t("popup.hook_error_title").to_string();
    let inner = render_centered_popup_box(frame, screen, ctx, 84, 20, title, z);
    let error_style = Style::default().fg(ctx.theme.status_conflicted);
    let mut lines: Vec<_> = output
        .lines()
        .map(|line| ReadOnlyLine::plain(line, error_style))
        .collect();
    if lines.is_empty() {
        lines.push(ReadOnlyLine::plain(
            ctx.t("popup.hook_error_fallback").to_owned(),
            error_style,
        ));
    }
    let hint = ctx.t_hints(
        "popup.hook_error_preserved",
        &ctx.hints(&[crate::config::KeymapScope::Modal])
            .key("close", crate::keymap::KeyAction::Cancel),
    );
    lines.push(ReadOnlyLine::plain("", Style::default()));
    lines.push(ReadOnlyLine::plain(
        hint,
        Style::default().fg(ctx.theme.fg_muted),
    ));
    render_read_only_rows(frame, inner, ctx, offset, &lines);
}

fn render_shortcuts_help_popup(
    frame: &mut Frame<'_>,
    inner: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    query: &str,
    selected: usize,
    z: u8,
) {
    if inner.width < 12 || inner.height < 4 {
        return;
    }
    let git_summary = state.git_executable_summary();
    let has_git_row = git_summary.is_some() && inner.height >= 6;
    let search_rect = Rect::new(inner.x, inner.y, inner.width, 1);
    let div_rect = Rect::new(inner.x, inner.y + 1, inner.width, 1);
    let list_h = inner.height.saturating_sub(if has_git_row { 4 } else { 3 });
    let list_rect = Rect::new(inner.x, inner.y + 2, inner.width, list_h);
    let git_rect = Rect::new(
        inner.x,
        inner.y + inner.height.saturating_sub(2),
        inner.width,
        1,
    );
    let foot_rect = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);

    let prompt_prefix = " > ";
    let hint = |actions: &[KeyAction]| shortcuts_help_hint(&state.config.keymap, actions);
    let confirm_key = hint(&[KeyAction::Confirm, KeyAction::TextConfirm]);
    let cancel_key = hint(&[KeyAction::Cancel, KeyAction::TextCancel]);
    let close = format!(
        " [{}] ",
        cancel_key.unwrap_or_else(|| ctx.t("help.close_button"))
    );
    let avail_query_w =
        (inner.width as usize).saturating_sub(prompt_prefix.width() + close.width() + 2);
    let mut search_spans: Vec<Span<'_>> = vec![Span::styled(
        prompt_prefix,
        Style::default()
            .fg(ctx.theme.fg_accent_link)
            .bg(ctx.theme.bg_panel)
            .add_modifier(Modifier::BOLD),
    )];
    let mut used_search_w = prompt_prefix.width();
    if query.is_empty() {
        let placeholder = truncate_display_width(ctx.t("help.search_placeholder"), avail_query_w);
        used_search_w += placeholder.width();
        search_spans.push(Span::styled(
            placeholder,
            Style::default()
                .fg(ctx.theme.fg_muted)
                .bg(ctx.theme.bg_panel),
        ));
    } else {
        let q_disp = truncate_display_width(query, avail_query_w);
        used_search_w += q_disp.width() + 1;
        search_spans.push(Span::styled(
            q_disp,
            Style::default()
                .fg(ctx.theme.fg_bright)
                .bg(ctx.theme.bg_panel),
        ));
        search_spans.push(Span::styled(
            "▏",
            Style::default()
                .fg(ctx.theme.fg_accent_link)
                .bg(ctx.theme.bg_panel),
        ));
    }
    let search_gap = (inner.width as usize).saturating_sub(used_search_w + close.width());
    if search_gap > 0 {
        search_spans.push(Span::styled(
            " ".repeat(search_gap),
            Style::default().bg(ctx.theme.bg_panel),
        ));
    }
    search_spans.push(Span::styled(
        close.as_str(),
        Style::default()
            .fg(ctx.theme.fg_muted)
            .bg(ctx.theme.bg_panel),
    ));
    frame.render_widget(
        Paragraph::new(Line::from(search_spans)).style(Style::default().bg(ctx.theme.bg_panel)),
        search_rect,
    );
    crate::views::register_right_esc_cancel(ctx, search_rect, &close, z + 2);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(ctx.theme.border_splitter),
        )))
        .style(Style::default().bg(ctx.theme.bg_elevated)),
        div_rect,
    );

    let rows = crate::keymap::build_help_rows(state, query);
    let resolved = crate::keymap::resolve_help_selection(&rows, selected);
    let show_scope = !query.trim().is_empty();

    let selected_run = match rows.get(resolved) {
        Some(crate::keymap::HelpRow::Entry { run, .. }) => run.as_ref(),
        _ => None,
    };
    let unavailable =
        selected_run.is_some_and(|run| !crate::keymap::is_action_applicable(run, state));

    if !rows.iter().any(crate::keymap::HelpRow::is_selectable) {
        let empty_msg = Line::from(Span::styled(
            format!("  {}", ctx.t("help.no_match")),
            Style::default().fg(ctx.theme.fg_muted),
        ));
        frame.render_widget(
            Paragraph::new(empty_msg).style(Style::default().bg(ctx.theme.bg_elevated)),
            list_rect,
        );
    } else {
        let vis_h = list_h as usize;
        let (list_rect, _, scroll_y) = ctx.list_scrollbar(
            frame,
            list_rect,
            rows.len(),
            resolved,
            crate::widgets::scrollbar::ScrollTarget::Popup,
        );
        let inner = list_rect;
        let key_col_w = 22usize;
        let mut lines: Vec<Line<'_>> = Vec::with_capacity(vis_h);

        for (idx, row) in rows.iter().enumerate().skip(scroll_y).take(vis_h) {
            match row {
                crate::keymap::HelpRow::Section(title) => {
                    lines.push(Line::from(Span::styled(
                        truncate_display_width(&format!(" {title}"), inner.width as usize),
                        Style::default()
                            .fg(ctx.theme.fg_accent_link)
                            .bg(ctx.theme.bg_elevated)
                            .add_modifier(Modifier::BOLD),
                    )));
                }
                crate::keymap::HelpRow::Entry {
                    keys,
                    desc,
                    scope_tag,
                    run,
                } => {
                    let target = HitTarget::HelpRow(idx);
                    let hovered = ctx.hover_target == Some(&target);
                    ctx.hit_registry.register(
                        Rect::new(
                            list_rect.x,
                            list_rect.y + (idx - scroll_y) as u16,
                            list_rect.width,
                            1,
                        ),
                        z.saturating_add(2),
                        target,
                    );
                    let is_sel = idx == resolved;
                    let row_bg = if is_sel {
                        ctx.theme.bg_selection_focused
                    } else if hovered {
                        ctx.theme.bg_hover
                    } else {
                        ctx.theme.bg_elevated
                    };
                    let key_bg = if is_sel {
                        ctx.theme.bg_selection_focused
                    } else {
                        ctx.theme.bg_panel
                    };
                    let key_fg = if is_sel {
                        ctx.theme.fg_accent_link
                    } else {
                        ctx.theme.fg_bright
                    };
                    let desc_fg = if is_sel {
                        ctx.theme.fg_bright
                    } else {
                        ctx.theme.fg_primary
                    };

                    let key_badge = format!(" {keys} ");
                    let pad_after = key_col_w.saturating_sub(2 + key_badge.width()).max(2);
                    let right_scope = if show_scope {
                        format!(" [{scope_tag}]")
                    } else {
                        String::new()
                    };
                    let confirm_tag = if is_sel && run.is_some() && !unavailable {
                        confirm_key.map(|key| {
                            if key == "Enter" {
                                " ↵ ".to_owned()
                            } else {
                                format!(" [{key}] ")
                            }
                        })
                    } else {
                        None
                    };
                    let enter_tag = confirm_tag.as_deref().unwrap_or("  ");
                    let left_fixed = 2 + key_badge.width() + pad_after;
                    let right_w = right_scope.width() + enter_tag.width();
                    let desc_budget = (inner.width as usize).saturating_sub(left_fixed + right_w);
                    let desc_disp = truncate_display_width(desc, desc_budget);
                    let mid_gap = (inner.width as usize)
                        .saturating_sub(left_fixed + desc_disp.width() + right_w);

                    let mut row_spans = vec![
                        Span::styled("  ", Style::default().bg(row_bg)),
                        Span::styled(
                            key_badge,
                            Style::default()
                                .fg(key_fg)
                                .bg(key_bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(" ".repeat(pad_after), Style::default().bg(row_bg)),
                        Span::styled(desc_disp, Style::default().fg(desc_fg).bg(row_bg)),
                    ];
                    if mid_gap > 0 {
                        row_spans.push(Span::styled(
                            " ".repeat(mid_gap),
                            Style::default().bg(row_bg),
                        ));
                    }
                    if !right_scope.is_empty() {
                        row_spans.push(Span::styled(
                            right_scope,
                            Style::default().fg(ctx.theme.fg_muted).bg(row_bg),
                        ));
                    }
                    row_spans.push(Span::styled(
                        enter_tag.to_owned(),
                        Style::default()
                            .fg(ctx.theme.fg_accent_link)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                    lines.push(Line::from(row_spans));
                }
            }
        }
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(ctx.theme.bg_elevated)),
            list_rect,
        );
    }

    if has_git_row && let Some((summary, is_err)) = git_summary {
        let style = if is_err {
            Style::default()
                .fg(ctx.theme.status_conflicted)
                .bg(ctx.theme.bg_panel)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(ctx.theme.fg_primary)
                .bg(ctx.theme.bg_panel)
        };
        let git_line = Line::from(Span::styled(
            truncate_display_width(&format!(" {summary}"), inner.width as usize),
            style,
        ));
        frame.render_widget(
            Paragraph::new(git_line).style(Style::default().bg(ctx.theme.bg_panel)),
            git_rect,
        );
    }

    let mut hints = Vec::new();
    if unavailable {
        hints.push(ctx.t("help.footer_unavailable").to_owned());
    }
    if rows.iter().any(crate::keymap::HelpRow::is_selectable) {
        let keys = [
            hint(&[KeyAction::CursorUp, KeyAction::TextMoveUp]),
            hint(&[KeyAction::CursorDown, KeyAction::TextMoveDown]),
            hint(&[KeyAction::PageUp]),
            hint(&[KeyAction::PageDown]),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("/");
        hints.push(if keys.is_empty() {
            ctx.t("help.footer_select_mouse").to_owned()
        } else {
            ctx.t_fmt("help.footer_select", &[("keys", &keys)])
        });
    }
    if let Some(key) = confirm_key.filter(|_| selected_run.is_some() && !unavailable) {
        hints.push(ctx.t_fmt("help.footer_run", &[("key", key)]));
    }
    if let Some(key) = hint(&[KeyAction::TextClearLine]) {
        hints.push(ctx.t_fmt("help.footer_clear", &[("key", key)]));
    }
    if let Some(key) = cancel_key {
        hints.push(ctx.t_fmt("help.footer_close", &[("key", key)]));
    }
    let foot_text = hints.join(" · ");
    let foot_line = Line::from(Span::styled(
        truncate_display_width(&format!(" {foot_text}"), inner.width as usize),
        Style::default()
            .fg(ctx.theme.fg_muted)
            .bg(ctx.theme.bg_panel),
    ));
    frame.render_widget(
        Paragraph::new(foot_line).style(Style::default().bg(ctx.theme.bg_panel)),
        foot_rect,
    );
}

/// Pads `line` with trailing spaces to `total_width` and applies `bg` so
/// `Paragraph` paints the background across the full row instead of stopping at the text end.
fn pad_line_bg<'a>(mut line: Line<'a>, total_width: u16, bg: ratatui::style::Color) -> Line<'a> {
    let pad = (total_width as usize).saturating_sub(line.width());
    if pad > 0 {
        line.spans.push(Span::raw(" ".repeat(pad)));
    }
    line.style(Style::default().bg(bg))
}

#[allow(clippy::too_many_arguments)]
fn render_filter_editor_popup(
    frame: &mut Frame<'_>,
    inner: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    field: FilterField,
    query: &str,
    selected: usize,
    selection_touched: bool,
    z: u8,
) {
    let header_lines = vec![
        Line::from(vec![
            Span::styled(" › ", Style::default().fg(ctx.theme.fg_accent_link)),
            Span::styled(
                format!("{query}▏"),
                Style::default().fg(ctx.theme.fg_bright),
            ),
        ]),
        Line::from(Span::styled(
            format!(
                " {}",
                ctx.i18n
                    .map_or(field.hint(), |i| i.filter_field_hint(field))
            ),
            Style::default().fg(ctx.theme.fg_muted),
        )),
        Line::from(Span::styled(
            ctx.t_hints(
                "filter.editor_hint",
                &ctx.hints(&[crate::config::KeymapScope::TextInput])
                    .key("confirm", crate::keymap::KeyAction::TextConfirm)
                    .key("complete", crate::keymap::KeyAction::TextComplete)
                    .key("close", crate::keymap::KeyAction::TextCancel),
            ),
            Style::default().fg(ctx.theme.fg_muted),
        )),
    ];
    let header_h = inner.height.min(3);
    frame.render_widget(
        Paragraph::new(header_lines),
        Rect::new(inner.x, inner.y, inner.width, header_h),
    );
    let has_favorites = !state
        .log
        .favorite_branch_names(state.repo_snapshot.as_ref())
        .is_empty();
    let history = state.log.filter.history_for(field);
    let suggestions = crate::log_view::filter_suggestions_with_context(
        field,
        state.repo_snapshot.as_deref(),
        query,
        has_favorites,
        history,
    );
    let room = inner.height.saturating_sub(3) as usize;
    let (list, sel, start) = ctx.list_scrollbar(
        frame,
        Rect::new(inner.x, inner.y + 3, inner.width, room as u16),
        suggestions.len(),
        selected,
        crate::widgets::scrollbar::ScrollTarget::Popup,
    );
    let mut row_lines = Vec::with_capacity(room);
    let any_row_hovered = matches!(ctx.hover_target, Some(HitTarget::FilterEditorRow(_)));
    for (vis_idx, (idx, s)) in suggestions
        .iter()
        .enumerate()
        .skip(start)
        .take(room)
        .enumerate()
    {
        let target = HitTarget::FilterEditorRow(idx);
        let hovered = ctx.hover_target == Some(&target);
        let row_y = list.y.saturating_add(vis_idx as u16);
        ctx.hit_registry.register(
            Rect::new(list.x, row_y, list.width, 1),
            z.saturating_add(2),
            target,
        );
        let bg = if idx == sel && (selection_touched || !query.is_empty()) {
            ctx.theme.bg_selection_focused
        } else if hovered || (idx == sel && !any_row_hovered) {
            ctx.theme.bg_hover
        } else {
            ctx.theme.bg_elevated
        };
        row_lines.push(pad_line_bg(
            Line::from(Span::styled(
                format!(
                    "   {}",
                    truncate_to_width(s, list.width.saturating_sub(4) as usize)
                ),
                Style::default().fg(ctx.theme.fg_primary),
            )),
            list.width,
            bg,
        ));
    }
    frame.render_widget(Paragraph::new(row_lines), list);
}

fn render_goto_revision_popup(
    frame: &mut Frame<'_>,
    inner: Rect,
    state: &AppState,
    ctx: &RenderContext<'_>,
    query: &str,
) {
    let resolved = state
        .repo_snapshot
        .as_ref()
        .and_then(|s| s.resolve_revision(query).map(|oid| (s, oid)));
    let preview = match resolved {
        Some((s, oid)) => {
            let subject = s
                .commits
                .iter()
                .find(|c| c.oid == oid)
                .map(|c| c.subject.as_str())
                .unwrap_or("");
            Line::from(vec![
                Span::styled(
                    format!(" → {} ", oid.short()),
                    Style::default().fg(ctx.theme.fg_accent_link),
                ),
                Span::styled(
                    truncate_to_width(subject, inner.width.saturating_sub(12) as usize),
                    Style::default().fg(ctx.theme.fg_primary),
                ),
            ])
        }
        None if query.is_empty() => Line::from(""),
        None => Line::from(Span::styled(
            ctx.t("popup.goto_no_match").to_string(),
            Style::default().fg(ctx.theme.status_conflicted),
        )),
    };
    let lines = vec![
        Line::from(vec![
            Span::styled(" › ", Style::default().fg(ctx.theme.fg_accent_link)),
            Span::styled(
                format!("{query}▏"),
                Style::default().fg(ctx.theme.fg_bright),
            ),
        ]),
        preview,
        Line::from(Span::styled(
            ctx.t_hints(
                "popup.goto_hint",
                &popup_input_hints(ctx).key("browse", crate::keymap::KeyAction::ModalActionAlt),
            ),
            Style::default().fg(ctx.theme.fg_muted),
        )),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_choose_adjacent_popup(
    frame: &mut Frame<'_>,
    inner: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    is_parent: bool,
    selected: usize,
) {
    let mut lines = Vec::new();
    let candidates: Vec<jbgit_core::Oid> = if is_parent {
        let vis = state
            .log
            .graph
            .parent_candidates(state.repo_snapshot.as_ref());
        if !vis.is_empty() {
            vis.into_iter().map(|(_, oid)| oid).collect()
        } else {
            state
                .log_commit_at(state.log.graph.selected_idx)
                .map(|c| c.parents.clone())
                .unwrap_or_default()
        }
    } else {
        state
            .log
            .graph
            .child_candidates(state.repo_snapshot.as_ref())
            .into_iter()
            .map(|(_, oid)| oid)
            .collect()
    };

    let (inner, _, offset) = ctx.list_scrollbar(
        frame,
        inner,
        candidates.len(),
        selected,
        crate::widgets::scrollbar::ScrollTarget::Popup,
    );
    if let Some(snap) = &state.repo_snapshot
        && !candidates.is_empty()
    {
        let now = chrono::Local::now().timestamp();
        let sel = selected.min(candidates.len().saturating_sub(1));
        for (idx, oid) in candidates
            .iter()
            .enumerate()
            .skip(offset)
            .take(inner.height as usize)
        {
            let commit = snap.commits.iter().find(|c| c.oid == *oid);
            let bg = if idx == sel {
                ctx.theme.bg_selection_focused
            } else {
                ctx.theme.bg_elevated
            };
            let prefix = format!(" {}. {} ", idx + 1, oid.short());
            if let Some(c) = commit {
                let date = ctx.format_relative_time(c.timestamp, now);
                let meta = format!("  {} · {}", c.author_name, date);
                let subj_budget =
                    (inner.width as usize).saturating_sub(prefix.width() + meta.width() + 2);
                let quoted_subj = format!("\"{}\"", truncate_to_width(&c.subject, subj_budget));
                lines.push(pad_line_bg(
                    Line::from(vec![
                        Span::styled(prefix, Style::default().fg(ctx.theme.fg_accent_link)),
                        Span::styled(quoted_subj, Style::default().fg(ctx.theme.fg_bright)),
                        Span::styled(meta, Style::default().fg(ctx.theme.fg_muted)),
                    ]),
                    inner.width,
                    bg,
                ));
            } else {
                let fallback = ctx.t("popup.choose_parent_outside");
                let max_subj = (inner.width as usize).saturating_sub(prefix.width());
                lines.push(pad_line_bg(
                    Line::from(vec![
                        Span::styled(prefix, Style::default().fg(ctx.theme.fg_accent_link)),
                        Span::styled(
                            truncate_to_width(fallback, max_subj),
                            Style::default().fg(ctx.theme.fg_muted),
                        ),
                    ]),
                    inner.width,
                    bg,
                ));
            }
        }
    }
    if lines.is_empty() {
        let key = if is_parent {
            "popup.choose_parent_none"
        } else {
            "popup.choose_child_none"
        };
        lines.push(Line::from(Span::styled(
            ctx.t(key).to_string(),
            Style::default().fg(ctx.theme.fg_muted),
        )));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_commit_message_modal(
    frame: &mut Frame<'_>,
    screen: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    oid: jbgit_core::Oid,
    subject: &str,
    message: &std::sync::Arc<str>,
    scroll: usize,
    z: u8,
) {
    let short = oid.short();
    let title = ctx.t_fmt(
        "popup.commit_message_title",
        &[
            ("short", &short),
            ("subject", &truncate_to_width(subject, 48)),
        ],
    );
    let max_w = screen.width.saturating_sub(6).clamp(40, 100);
    let max_h = screen.height.saturating_sub(4).clamp(10, 36);
    let inner = render_centered_popup_box(frame, screen, ctx, max_w, max_h, title, z);
    if inner.width < 8 || inner.height < 3 {
        return;
    }

    let body_h = inner.height.saturating_sub(1) as usize;
    let footer_rect = Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1);
    let width = inner.width.saturating_sub(2).max(8) as usize;

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut hits: Vec<(usize, u16, u16, jbgit_core::Oid)> = Vec::new();
    let message_links = state
        .log
        .commit_links
        .expanded(state.repo_snapshot.as_ref(), message);

    for (idx, raw) in message.lines().enumerate() {
        let kind = jbgit_core::classify_message_line(idx, raw);
        let base = match kind {
            jbgit_core::MessageLineKind::Subject => Style::default()
                .fg(ctx.theme.fg_bright)
                .add_modifier(Modifier::BOLD),
            jbgit_core::MessageLineKind::Trailer => {
                Style::default().fg(ctx.theme.ref_remote.pill_fg)
            }
            jbgit_core::MessageLineKind::Body => Style::default().fg(ctx.theme.fg_primary),
        };
        if raw.is_empty() {
            lines.push(Line::from(""));
            continue;
        }
        for (chunk, links) in
            crate::log_view::wrapped_message_line(raw, width, message_links.line_spans(idx))
        {
            let line_idx = lines.len();
            let (spans, line_hits) =
                crate::views::log_details::commit_details::render_body_chunk_with_links(
                    &chunk, width, base, &links, ctx.theme,
                );
            for (hx, hw, target_oid) in line_hits {
                hits.push((line_idx, hx, hw, target_oid));
            }
            lines.push(Line::from(spans));
        }
    }

    let max_scroll = lines.len().saturating_sub(body_h);
    ctx.record_scroll_bound(
        crate::app::ScrollPane::CommitMessageModal,
        body_h,
        max_scroll,
    );
    let off = scroll.min(max_scroll);
    let list = ctx.scrollbar(
        frame,
        Rect {
            height: body_h as u16,
            ..inner
        },
        lines.len(),
        off,
        crate::app::ScrollPane::CommitMessageModal,
    );
    let inner = Rect {
        width: list.width,
        ..inner
    };

    for (vis_y, idx) in (off..lines.len()).take(body_h).enumerate() {
        let rect = Rect::new(inner.x, inner.y + vis_y as u16, inner.width, 1);
        frame.render_widget(Paragraph::new(lines[idx].clone()), rect);
        for &(li, hx, hw, target_oid) in &hits {
            if li == idx && hx < inner.width {
                let w = hw.min(inner.width - hx);
                ctx.hit_registry.register(
                    Rect::new(inner.x + hx, rect.y, w, 1),
                    z + 2,
                    HitTarget::DetailsCommitHash { oid: target_oid },
                );
            }
        }
    }

    use crate::keymap::KeyAction;
    let mut footer = Vec::new();
    if !hits.is_empty() {
        if let Some(key) =
            crate::input::keyboard::commit_link_hint_key(state, &KeyAction::Confirm, false)
        {
            footer.push(ctx.t_fmt("popup.commit_links_hint", &[("key", &key)]));
        } else {
            footer.push(ctx.t("popup.commit_message_click_sha").to_string());
        }
    }
    footer.push(
        ctx.t_hints(
            "popup.commit_message_footer",
            &ctx.hints(&[crate::config::KeymapScope::Modal])
                .keys("scroll", &[KeyAction::CursorUp, KeyAction::CursorDown])
                .keys("page", &[KeyAction::PageUp, KeyAction::PageDown])
                .keys("close", &[KeyAction::Cancel, KeyAction::ModalClose]),
        ),
    );
    render_commit_link_footer(frame, footer_rect, ctx, &footer.join(" · "));
}

pub(super) fn render_commit_links(
    frame: &mut Frame<'_>,
    screen: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    targets: &[jbgit_core::Oid],
    selected: usize,
    z: u8,
) {
    use crate::input::keyboard::commit_link_hint_key;
    use crate::keymap::KeyAction;

    let inner = render_centered_popup_box(
        frame,
        screen,
        ctx,
        75,
        targets.len().saturating_add(3).min(18) as u16,
        ctx.t("popup.commit_links_title").to_string(),
        z,
    );
    let visible = inner.height.saturating_sub(1) as usize;
    let (list, selected, offset) = ctx.list_scrollbar(
        frame,
        Rect {
            height: visible as u16,
            ..inner
        },
        targets.len(),
        selected,
        crate::widgets::scrollbar::ScrollTarget::Links,
    );
    let snap = state.repo_snapshot.as_deref();
    for (idx, oid) in targets.iter().enumerate().skip(offset).take(visible) {
        let subject = snap
            .and_then(|s| s.commit(oid))
            .map(|c| c.subject.as_str())
            .unwrap_or_else(|| ctx.t("popup.choose_parent_outside"));
        let short = oid.short();
        let hash = if targets
            .iter()
            .any(|other| other != oid && other.matches_hex_prefix(&short))
        {
            oid.to_string()
        } else {
            short
        };
        let text = format!(" {hash}  {subject}");
        let rect = Rect::new(inner.x, inner.y + (idx - offset) as u16, list.width, 1);
        let background = if idx == selected {
            ctx.theme.bg_selection_focused
        } else {
            ctx.theme.bg_elevated
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                truncate_to_width(&text, rect.width as usize),
                Style::default().fg(ctx.theme.fg_bright),
            ))
            .style(Style::default().bg(background)),
            rect,
        );
        ctx.hit_registry
            .register(rect, z + 2, HitTarget::CommitLinkRow(idx));
    }
    let mut footer = Vec::new();
    let up = commit_link_hint_key(state, &KeyAction::CursorUp, true);
    let down = commit_link_hint_key(state, &KeyAction::CursorDown, true);
    let movement = [up, down]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("/");
    if !movement.is_empty() {
        footer.push(ctx.t_fmt("popup.commit_links_move", &[("key", &movement)]));
    }
    if let Some(key) = commit_link_hint_key(state, &KeyAction::Confirm, true) {
        footer.push(ctx.t_fmt("popup.commit_links_open", &[("key", &key)]));
    }
    if let Some(key) = commit_link_hint_key(state, &KeyAction::Cancel, true)
        .or_else(|| commit_link_hint_key(state, &KeyAction::ModalClose, true))
    {
        footer.push(ctx.t_fmt("popup.commit_links_close", &[("key", &key)]));
    }
    if inner.height > 0 {
        let footer_rect = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);
        render_commit_link_footer(frame, footer_rect, ctx, &footer.join(" · "));
    }
}

fn render_commit_link_footer(
    frame: &mut Frame<'_>,
    area: Rect,
    ctx: &RenderContext<'_>,
    text: &str,
) {
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_to_width(&format!(" {text}"), area.width as usize),
            Style::default().fg(ctx.theme.fg_muted),
        ))
        .style(Style::default().bg(ctx.theme.bg_panel)),
        area,
    );
}

fn render_commit_history_popup(
    frame: &mut Frame<'_>,
    inner: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    query: &str,
    selected: usize,
) {
    let candidates = state
        .stage_workbench
        .commit_history_candidates(state.repo_snapshot.as_deref());
    let q_low = query.to_ascii_lowercase();
    let filtered: Vec<(usize, &String)> = candidates
        .iter()
        .enumerate()
        .filter(|(_, m)| q_low.is_empty() || m.to_ascii_lowercase().contains(&q_low))
        .collect();
    let header = Line::from(vec![
        Span::styled(
            ctx.t("popup.commit_history_filter").to_string(),
            Style::default().fg(ctx.theme.fg_muted),
        ),
        Span::styled(
            format!("{query}▏"),
            Style::default().fg(ctx.theme.fg_bright),
        ),
    ]);
    if inner.height > 0 {
        frame.render_widget(
            Paragraph::new(header),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
    }
    let room = inner.height.saturating_sub(2) as usize;
    let (list, sel, start) = ctx.list_scrollbar(
        frame,
        Rect::new(inner.x, inner.y + 1, inner.width, room as u16),
        filtered.len(),
        selected,
        crate::widgets::scrollbar::ScrollTarget::Popup,
    );
    if filtered.is_empty() {
        if inner.height > 1 {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    ctx.t("popup.commit_history_empty").to_string(),
                    Style::default().fg(ctx.theme.fg_muted),
                ))),
                Rect::new(inner.x, inner.y + 1, inner.width, 1),
            );
        }
    } else {
        let mut row_lines = Vec::with_capacity(room);
        for (vis, (_, msg)) in filtered.iter().enumerate().skip(start).take(room) {
            let is_sel = vis == sel;
            let bg = if is_sel {
                ctx.theme.bg_selection_focused
            } else {
                ctx.theme.bg_elevated
            };
            let first_line = msg.lines().next().unwrap_or("");
            row_lines.push(pad_line_bg(
                Line::from(Span::styled(
                    format!(
                        " {}",
                        truncate_to_width(first_line, list.width.saturating_sub(2) as usize)
                    ),
                    Style::default().fg(if is_sel {
                        ctx.theme.fg_bright
                    } else {
                        ctx.theme.fg_primary
                    }),
                )),
                list.width,
                bg,
            ));
        }
        frame.render_widget(Paragraph::new(row_lines), list);
    }
}

struct ReadOnlyLine<'a> {
    text: std::borrow::Cow<'a, str>,
    style: Style,
    compare: [Option<&'a String>; 2],
    word_bg: Option<Color>,
}

impl<'a> ReadOnlyLine<'a> {
    fn plain(text: impl Into<std::borrow::Cow<'a, str>>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
            compare: [None; 2],
            word_bg: None,
        }
    }

    fn indent(&self) -> &'static str {
        if self.word_bg.is_some() { "   " } else { " " }
    }
}

fn render_read_only_rows(
    frame: &mut Frame<'_>,
    inner: Rect,
    ctx: &mut RenderContext<'_>,
    offset: usize,
    lines: &[ReadOnlyLine<'_>],
) {
    let pane = crate::app::ScrollPane::ReadOnlyModal;
    let page = usize::from(inner.height);
    let tab = ctx.diff_tab_size();
    // Measure at the actual gutter width. Compute word diffs and styled spans
    // only for logical lines intersecting the visible window.
    let (heights, total) = crate::widgets::scrollbar::wrapped_layout(inner, lines.len(), |width| {
        let heights: Vec<_> = lines
            .iter()
            .map(|line| {
                wrapped_line_row_count(&line.text, width.saturating_sub(line.indent().len()), tab)
            })
            .collect();
        let total = heights.iter().sum();
        (heights, total)
    });
    let max = total.saturating_sub(page);
    ctx.record_scroll_bound(pane, page, max);
    let mut skip = offset.min(max);
    let body = ctx.scrollbar_with_body(frame, inner, total, skip, pane);
    let mut visible = Vec::with_capacity(page);
    for (line, height) in lines.iter().zip(heights) {
        if visible.len() == page {
            break;
        }
        if skip >= height {
            skip -= height;
            continue;
        }
        let indent = line.indent();
        let opts = DiffLineRenderOptions::plain(
            usize::from(body.width).saturating_sub(indent.len()),
            tab,
            line.style,
            line.word_bg.unwrap_or(Color::Reset),
            ctx.theme.true_color,
        );
        let mut ranges: Vec<_> = line
            .compare
            .iter()
            .flatten()
            .flat_map(|other| word_diff(&line.text, other).0)
            .collect();
        // StyleCursor advances monotonically. The two comparisons are
        // individually ordered but may start at opposite ends of the line.
        ranges.sort_unstable();
        for mut spans in wrap_diff_line_spans_opts(&line.text, &[], &ranges, opts)
            .into_iter()
            .skip(skip)
            .take(page - visible.len())
        {
            spans.insert(0, Span::raw(indent));
            visible.push(Line::from(spans));
        }
        skip = 0;
    }
    frame.render_widget(Paragraph::new(visible), body);
}

/// Confirm / cancel placeholders shared by the single-line input popups.
fn popup_input_hints<'a>(ctx: &'a RenderContext<'_>) -> crate::keymap::HintArgs<'a> {
    ctx.hints(&[
        crate::config::KeymapScope::TextInput,
        crate::config::KeymapScope::Modal,
    ])
    .key("confirm", crate::keymap::KeyAction::TextConfirm)
    .key("close", crate::keymap::KeyAction::TextCancel)
}
