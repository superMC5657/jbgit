pub mod annotate;
pub mod banner;
pub mod commit;
pub mod commit_diff;
pub mod conflict_merge;
pub mod conflict_queue;
pub mod console;
pub mod dialogs;
pub mod file_history;
pub mod footer;
pub mod header;
pub mod log;
pub mod log_branches;
pub mod log_details;
pub mod overlays;
pub mod palette_preview;
pub mod push_dialog;
pub mod reflog;
pub mod stash;

use jbgit_core::{PaneId, SplitAxis, SplitterId, WorkspaceTab};
use ratatui::Frame;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{AppState, RenderContext};
use crate::hit_test::HitTarget;
use crate::theme::ThemePalette;
use crate::widgets::{DividerProps, OneCellSplitter};

pub(crate) const MIN_TERMINAL_WIDTH: u16 = 40;
pub(crate) const MIN_TERMINAL_HEIGHT: u16 = 10;

struct WorkspaceVerticalLayout {
    body: Rect,
    banner_h: u16,
    footer_plan: footer::FooterRenderPlan,
}

/// Compute workspace geometry before rendering and record the resulting pane space.
fn workspace_vertical_layout(state: &AppState) -> WorkspaceVerticalLayout {
    let area = state.terminal_area;
    let header_h = 1u16.min(area.height);
    let tabs_h = 1u16.min(area.height.saturating_sub(header_h));
    let banner_raw = u16::from(banner::banner_visible(state));
    let avail_after_top = area.height.saturating_sub(header_h).saturating_sub(tabs_h);
    let max_footer_cap = area
        .height
        .saturating_sub(header_h + tabs_h + banner_raw + 4)
        .max(1)
        .min(avail_after_top);
    let footer_plan = footer::plan_footer_bar(
        state,
        area.width,
        max_footer_cap,
        state.hover_target.as_ref(),
    );
    let footer_h = footer_plan.height;
    let banner_h = banner_raw.min(area.height.saturating_sub(header_h + tabs_h + footer_h + 4));
    let body_h = area
        .height
        .saturating_sub(header_h)
        .saturating_sub(tabs_h)
        .saturating_sub(banner_h)
        .saturating_sub(footer_h);
    let body = Rect::new(
        area.x,
        area.y.saturating_add(header_h + tabs_h + banner_h),
        area.width,
        body_h,
    );
    WorkspaceVerticalLayout {
        body,
        banner_h,
        footer_plan,
    }
}

pub fn render_app(frame: &mut Frame<'_>, state: &mut AppState) {
    let area = frame.area();
    state.terminal_area = area;
    state.log_body = None;
    state.hit_registry.clear();
    state.splitter_containers.clear();
    state.ensure_graph_cache();

    frame.render_widget(
        Block::default().style(Style::default().bg(state.theme.bg_canvas)),
        area,
    );

    if area.width < MIN_TERMINAL_WIDTH || area.height < MIN_TERMINAL_HEIGHT {
        state.log.graph_renderer.clear_scrollbars();
        let w_s = area.width.to_string();
        let h_s = area.height.to_string();
        let min_w_s = MIN_TERMINAL_WIDTH.to_string();
        let min_h_s = MIN_TERMINAL_HEIGHT.to_string();
        let msg = Paragraph::new(vec![
            Line::from(Span::styled(
                state.i18n.t("view.common.terminal_too_small"),
                Style::default()
                    .fg(state.theme.fg_bright)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                state.i18n.t_fmt(
                    "view.common.terminal_size",
                    &[
                        ("w", &w_s),
                        ("h", &h_s),
                        ("min_w", &min_w_s),
                        ("min_h", &min_h_s),
                    ],
                ),
                Style::default().fg(state.theme.fg_muted),
            )),
        ])
        .alignment(Alignment::Center)
        .style(Style::default().bg(state.theme.bg_canvas));

        let y = area.y.saturating_add(area.height / 2).saturating_sub(1);
        let box_rect = Rect::new(area.x, y, area.width, area.height.min(2));
        frame.render_widget(msg, box_rect);
        sanitize_wide_cells_for_diff(frame.buffer_mut(), &mut state.wide_cell_history);
        return;
    }

    // Keep the footer and key routing on a pane that can actually render.
    // Never change the underlying focus while a modal is taking input.
    let mut layout = workspace_vertical_layout(state);
    if state.active_tab == WorkspaceTab::Log
        && !state.log.details.diff.zoomed
        && state.modal_stack.is_empty()
        && !log::log_pane_is_visible(state, state.focused_pane, layout.body)
    {
        let pane = log::log_focus_fallback(state, state.focused_pane, layout.body);
        state.set_focus(WorkspaceTab::Log, pane);
        layout = workspace_vertical_layout(state);
    }

    let old_diff_visible = state.log_diff_is_visible();
    if state.active_tab == WorkspaceTab::Log {
        state.log_body = Some(layout.body);
    }
    let WorkspaceVerticalLayout {
        body: body_rect,
        banner_h,
        mut footer_plan,
    } = layout;
    let body_h = body_rect.height;
    let footer_h = footer_plan.height;
    if old_diff_visible != state.log_diff_is_visible() {
        // Reserve the original footer height so a mode-dependent footer cannot
        // repeatedly collapse and reopen a diff dock at its minimum height.
        footer_plan =
            footer::plan_footer_bar(state, area.width, footer_h, state.hover_target.as_ref());
    }
    let header_h = 1;
    let tabs_h = 1;
    let banner_rect = Rect::new(
        area.x,
        area.y.saturating_add(header_h).saturating_add(tabs_h),
        area.width,
        banner_h,
    );

    let header_rect = Rect::new(area.x, area.y, area.width, header_h);
    let tabs_rect = Rect::new(area.x, area.y.saturating_add(header_h), area.width, tabs_h);
    let footer_rect = Rect::new(
        area.x,
        area.y
            .saturating_add(header_h)
            .saturating_add(tabs_h)
            .saturating_add(banner_h)
            .saturating_add(body_h),
        area.width,
        footer_h,
    );

    let glyph_mode = state.glyph_mode;
    let focused_pane = state.focused_pane;
    let dragging_splitter = match state.drag_state {
        Some(crate::app::DragState::Splitter { splitter_id, .. }) => Some(splitter_id),
        _ => None,
    };
    if state.active_tab == WorkspaceTab::Log {
        // Pane header + filter bar sit above the commit table.
        state.log.graph.last_viewport_h = body_h.saturating_sub(2) as usize;
    }

    // Register splitter containers separately after collecting them from layout helpers
    let mut splitter_containers = Vec::new();
    let mut hit_registry = std::mem::take(&mut state.hit_registry);
    let mut graph_renderer = std::mem::take(&mut state.log.graph_renderer);
    let mut scroll_bounds = Vec::new();
    let mut list_selections = Vec::new();
    let mut commit_editor_viewport = None;
    graph_renderer.begin_frame();

    {
        let mut ctx = RenderContext {
            theme: &state.theme,
            glyph_mode,
            branch_colors: &state.branch_colors,
            hit_registry: &mut hit_registry,
            focused_pane,
            hover_target: state.hover_target.as_ref(),
            dragging_splitter,
            scrollbar_drag: match &state.drag_state {
                Some(crate::app::DragState::Scrollbar(drag)) => Some(drag),
                _ => None,
            },
            list_offsets: Some(&state.list_offsets),
            list_selections: Some(&mut list_selections),
            graph_renderer: Some(&mut graph_renderer),
            i18n: Some(&state.i18n),
            config: Some(&state.config),
            scroll_bounds: Some(&mut scroll_bounds),
            commit_editor_viewport: Some(&mut commit_editor_viewport),
            splitter_containers: Some(&mut splitter_containers),
        };

        header::render_top_header(frame, header_rect, state, &mut ctx);
        header::render_tab_bar(frame, tabs_rect, state, &mut ctx);
        banner::render_banner(frame, banner_rect, state, &mut ctx);

        match state.active_tab {
            WorkspaceTab::Commit => {
                commit::render_commit_tab(frame, body_rect, state, &mut ctx);
            }
            WorkspaceTab::Log => {
                log::render_log_tab(frame, body_rect, state, &mut ctx);
            }
            WorkspaceTab::Stash => {
                stash::render_stash_tab(frame, body_rect, state, &mut ctx);
            }
            WorkspaceTab::Console => {
                console::render_console_tab(frame, body_rect, state, &mut ctx);
            }
        }

        footer::render_footer_bar_with_plan(frame, footer_rect, state, &mut ctx, &footer_plan);
        overlays::render_hover_tooltip(frame, area, state, &ctx);
        overlays::render_which_key_popup(frame, area, footer_h, state, &ctx);
        overlays::render_modals(frame, area, state, &mut ctx);

        // Vector graph images go out only after every overlay is known.
        if let Some(renderer) = ctx.graph_renderer.take() {
            renderer.finish_frame(frame.buffer_mut(), area, &ctx);
        }
    }

    state.hit_registry = hit_registry;
    state.list_offsets.retain(|target, entry| {
        if let Some(bar) = state.hit_registry.scrollbar(*target) {
            let sel = list_selections
                .iter()
                .rev()
                .find_map(|&(t, s)| (t == *target).then_some(s));
            *entry = match *entry {
                crate::widgets::scrollbar::ListViewportOffset::Free { anchor, .. }
                    if anchor.is_none_or(|a| Some(a) == sel) =>
                {
                    crate::widgets::scrollbar::ListViewportOffset::Free {
                        offset: bar.offset,
                        anchor: sel,
                    }
                }
                _ => crate::widgets::scrollbar::ListViewportOffset::Follow(bar.offset),
            };
            true
        } else {
            false
        }
    });
    if let Some(bar) = state
        .hit_registry
        .scrollbar(crate::widgets::scrollbar::ScrollTarget::Log)
    {
        state.log.graph.scroll_offset = bar.offset;
    }
    state.log.graph_renderer = graph_renderer;
    state.bind_rendered_scroll_bounds(&scroll_bounds, commit_editor_viewport);
    for (id, axis, rect) in splitter_containers {
        state.splitter_containers.insert(id, (axis, rect));
    }
    sanitize_wide_cells_for_diff(frame.buffer_mut(), &mut state.wide_cell_history);
}

/// Renders a clean 1-line Darcula pane header bar (no outer box borders!) with an
/// active focus indicator bar (`▌` in `border_focused`) and registers `HitTarget::Pane`.
pub fn render_pane_frame(
    frame: &mut Frame<'_>,
    area: Rect,
    pane: PaneId,
    subtitle: &str,
    ctx: &mut RenderContext<'_>,
) -> Rect {
    render_pane_frame_with_focus(frame, area, pane, subtitle, ctx.focused_pane == pane, ctx)
}

fn render_pane_frame_with_focus(
    frame: &mut Frame<'_>,
    area: Rect,
    pane: PaneId,
    subtitle: &str,
    is_focused: bool,
    ctx: &mut RenderContext<'_>,
) -> Rect {
    if area.width == 0 || area.height == 0 {
        return Rect::ZERO;
    }

    ctx.hit_registry.register(area, 1, HitTarget::Pane(pane));

    let header_rect = Rect::new(area.x, area.y, area.width, 1);

    let bar_fg = if is_focused {
        ctx.theme.border_focused
    } else {
        ctx.theme.fg_muted
    };
    // The accent bar already marks focus; the title only gains weight.
    let title_style = if is_focused {
        Style::default()
            .fg(ctx.theme.fg_bright)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(ctx.theme.fg_primary)
    };
    let header_bg = if is_focused {
        ctx.theme.bg_panel
    } else {
        ctx.theme.bg_canvas
    };

    let mut spans = vec![
        Span::styled(
            if is_focused { "▌" } else { " " },
            Style::default().fg(bar_fg),
        ),
        Span::styled(ctx.pane_title(pane), title_style),
    ];
    if !subtitle.is_empty() {
        spans.push(Span::styled(
            format!("  {subtitle}"),
            Style::default().fg(ctx.theme.fg_muted),
        ));
    }

    let header = Paragraph::new(Line::from(spans)).style(Style::default().bg(header_bg));
    frame.render_widget(header, header_rect);

    Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    )
}

pub fn render_splitter_divider(
    frame: &mut Frame<'_>,
    divider: Rect,
    id: SplitterId,
    axis: SplitAxis,
    ctx: &mut RenderContext<'_>,
) {
    render_splitter_divider_z(frame, divider, id, axis, ctx, 2);
}

pub fn render_splitter_divider_z(
    frame: &mut Frame<'_>,
    divider: Rect,
    id: SplitterId,
    axis: SplitAxis,
    ctx: &mut RenderContext<'_>,
    z_index: u8,
) {
    let active = ctx.dragging_splitter == Some(id)
        || matches!(
            ctx.hover_target,
            Some(HitTarget::Splitter { id: hovered_id, .. }) if *hovered_id == id
        );
    OneCellSplitter::render_divider(
        frame,
        divider,
        DividerProps {
            id,
            axis,
            active,
            z_index,
        },
        ctx.theme,
        ctx.hit_registry,
    );
}

pub fn list_viewport(len: usize, selected: usize, visible_h: usize) -> (usize, usize) {
    if len == 0 || visible_h == 0 {
        return (0, 0);
    }
    let clamped = selected.min(len - 1);
    let offset = if clamped >= visible_h {
        clamped + 1 - visible_h
    } else {
        0
    };
    (clamped, offset)
}

pub fn row_background(
    is_sel: bool,
    is_focused: bool,
    is_hovered: bool,
    default_bg: Color,
    theme: &ThemePalette,
) -> Color {
    if is_sel {
        if is_focused {
            theme.bg_selection_focused
        } else {
            theme.bg_selection_unfocused
        }
    } else if is_hovered {
        theme.bg_hover
    } else {
        default_bg
    }
}

pub fn truncate_to_width(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if s.width() <= max_width {
        return s.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let target = max_width - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > target {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

/// Renders `text` truncated to `max_width` columns with byte `ranges`
/// painted in `hl` (search hits, word-diff, issue refs).
pub fn highlight_spans(
    text: &str,
    ranges: &[(usize, usize)],
    max_width: usize,
    base: Style,
    hl: Style,
) -> Vec<Span<'static>> {
    if max_width == 0 {
        return Vec::new();
    }
    let truncated = truncate_to_width(text, max_width);
    let (body, ellipsis) = match truncated.strip_suffix('…') {
        Some(b) if truncated.len() != text.len() || !text.ends_with('…') => (b, true),
        _ => (truncated.as_str(), false),
    };
    let limit = body.len();
    let mut spans = Vec::new();
    let mut pos = 0usize;
    for &(s, e) in ranges {
        let (s, e) = (s.min(limit), e.min(limit));
        if s >= e || s < pos || !body.is_char_boundary(s) || !body.is_char_boundary(e) {
            continue;
        }
        if s > pos {
            spans.push(Span::styled(body[pos..s].to_string(), base));
        }
        spans.push(Span::styled(body[s..e].to_string(), hl));
        pos = e;
    }
    if pos < limit {
        spans.push(Span::styled(body[pos..].to_string(), base));
    }
    if ellipsis {
        spans.push(Span::styled("…", base));
    }
    spans
}

/// Greedy display-width-aware wrapping (splits on `\n`, breaks on spaces when possible).
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for para in text.split('\n') {
        if para.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut line = String::new();
        let mut line_w = 0usize;
        for word in para.split_inclusive(' ') {
            let w = word.width();
            if line_w + w > width && !line.is_empty() {
                out.push(line.trim_end().to_string());
                line.clear();
                line_w = 0;
            }
            if w > width {
                for ch in word.chars() {
                    let cw = ch.width().unwrap_or(0);
                    if line_w + cw > width && !line.is_empty() {
                        out.push(std::mem::take(&mut line));
                        line_w = 0;
                    }
                    line.push(ch);
                    line_w += cw;
                }
            } else {
                line.push_str(word);
                line_w += w;
            }
        }
        if !line.is_empty() {
            out.push(line.trim_end().to_string());
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Truncates `left` to make room for `right` (plus `right_pad` trailing spaces),
/// padding with spaces so `right` stays aligned to the right edge of `width`.
pub fn fit_left_right_spans(
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    width: usize,
    right_pad: usize,
) -> Vec<Span<'static>> {
    let right_w: usize = right.iter().map(|s| s.content.width()).sum();
    let avail = width.saturating_sub(right_w + right_pad);
    let mut used = 0usize;
    let mut spans = Vec::new();
    for s in left {
        let w = s.content.width();
        if used + w <= avail {
            used += w;
            spans.push(s);
        } else {
            let rest = avail.saturating_sub(used);
            if rest > 0 {
                let truncated = truncate_to_width(&s.content, rest);
                used += truncated.width();
                spans.push(Span::styled(truncated, s.style));
            }
            break;
        }
    }
    spans.push(Span::raw(
        " ".repeat(avail.saturating_sub(used) + right_pad),
    ));
    spans.extend(right);
    spans
}

/// Renders a row of clickable, hover-highlighted toolbar buttons; returns the x after the last one.
pub(crate) fn render_toolbar<S: AsRef<str>, T: Copy>(
    frame: &mut Frame<'_>,
    area: Rect,
    ctx: &mut RenderContext<'_>,
    layer: u8,
    buttons: &[(S, bool, T)],
    make_target: impl Fn(T) -> HitTarget,
) -> u16 {
    frame.render_widget(
        Paragraph::new("").style(Style::default().bg(ctx.theme.bg_panel)),
        area,
    );
    let mut x = area.x;
    for (text, active, id) in buttons {
        let label = text.as_ref();
        let w = label.width() as u16;
        if x + w > area.right() {
            break;
        }
        let rect = Rect::new(x, area.y, w, 1);
        let target = make_target(*id);
        let hovered = ctx.hover_target == Some(&target);
        let style = if *active {
            Style::default()
                .fg(ctx.theme.fg_bright)
                .bg(ctx.theme.bg_selection_unfocused)
        } else if hovered {
            Style::default()
                .fg(ctx.theme.fg_bright)
                .bg(ctx.theme.bg_hover)
        } else {
            Style::default()
                .fg(ctx.theme.fg_muted)
                .bg(ctx.theme.bg_panel)
        };
        frame.render_widget(Paragraph::new(Span::styled(label.to_string(), style)), rect);
        ctx.hit_registry.register(rect, layer, target);
        x += w + 1;
    }
    x
}

/// Sanitizes double-width (e.g. CJK / emoji) background cells straddling the left
/// or right edge of a floating overlay rectangle `rect`.
///
/// Without this, `ratatui`'s `Buffer::diff` emits a 2-column glyph at `(rect.x - 1, y)`
/// and then skips `(rect.x, y)`, erasing the overlay's left border (`╭`/`│`).
pub(crate) fn sanitize_overlay_edges(buf: &mut ratatui::buffer::Buffer, rect: Rect) {
    let area = *buf.area();
    let r = rect.intersection(area);
    if r.is_empty() {
        return;
    }
    if r.x > area.x {
        let left_x = r.x - 1;
        for y in r.y..r.bottom() {
            if let Some(cell) = buf.cell_mut((left_x, y))
                && cell.symbol().width() > 1
            {
                cell.set_char(' ');
            }
        }
    }
    if r.right() < area.right() {
        let inner_right_x = r.right() - 1;
        let outer_right_x = r.right();
        for y in r.y..r.bottom() {
            let clipped_wide = buf
                .cell((inner_right_x, y))
                .is_some_and(|c| c.symbol().width() > 1);
            if clipped_wide && let Some(cell) = buf.cell_mut((outer_right_x, y)) {
                cell.set_char(' ');
            }
        }
    }
}

/// Modifiers that remain visually perceptible on a blank trailing column
/// (matches `ratatui-core`'s `VISIBLE_ON_BLANK`).
const VISIBLE_ON_BLANK_MODIFIERS: Modifier = Modifier::REVERSED
    .union(Modifier::UNDERLINED)
    .union(Modifier::SLOW_BLINK)
    .union(Modifier::RAPID_BLINK)
    .union(Modifier::CROSSED_OUT);

/// Per-frame record of wide-glyph column spans (`(packed & 0x7F) > 1` on
/// the starting column; bit `0x80` marks `bg == Reset` with no visible-on-blank
/// modifiers) used to detect overlapping/invisible wide-cell transitions across
/// `ratatui`'s `Buffer::diff`.
#[derive(Debug, Default)]
pub(crate) struct WideCellHistory {
    area: Rect,
    widths: Vec<u8>,
}

impl WideCellHistory {
    pub(crate) fn clear(&mut self) {
        self.area = Rect::ZERO;
        self.widths.clear();
    }
}

/// Sanitizes wide characters at the end of a frame and guards `Buffer::diff`
/// against wide-glyph overlap/tail-desync artifacts.
///
/// Addresses three terminal/Ratatui failure modes:
/// 1. A double-width glyph straddling a splitter/border or right viewport edge
///    has its trailing cell overwritten by `'│'`/clipping; blanking the clipped
///    lead cell preserves the border/divider intact.
/// 2. Trailing columns (`x + 1 .. x + w`) left unstyled by `Paragraph` inherit
///    the wide glyph's visible background/modifiers so the buffer matches what
///    the terminal displays.
/// 3. In `ratatui-core 0.1.2` `BufferDiff::next`, if Frame `N` has a wide glyph
///    at `px` (width `pw`) and Frame `N+1` places a wide glyph overlapping its
///    prefix (`rx < px < rx + cw`), `BufferDiff` advances `pos` past `px`
///    without inspecting `prev[px]`'s `previous_width`, potentially leaving the
///    exposed tail `tx in rx + cw .. px + pw` stale on screen (or if `prev[px]`
///    had `Color::Reset` with no visible-on-blank modifier, `TrailingState` is
///    skipped on narrowing). Marking only those exposed tail columns
///    `AlwaysUpdate` forces a clean repaint.
pub(crate) fn sanitize_wide_cells_for_diff(buf: &mut Buffer, history: &mut WideCellHistory) {
    let area = *buf.area();
    let w = area.width as usize;
    let h = area.height as usize;
    if w == 0 || h == 0 {
        history.clear();
        return;
    }
    if history.area != area || history.widths.len() != w * h {
        history.area = area;
        history.widths.clear();
        history.widths.resize(w * h, 0);
    }

    let mut cur_row = vec![0u8; w];
    let mut covered_tail = vec![false; w];
    for ry in 0..h {
        let y = area.y + ry as u16;
        cur_row.fill(0);
        covered_tail.fill(false);

        let mut rx = 0usize;
        while rx < w {
            let pos = (area.x + rx as u16, y);
            let (sym_w, head_bg, head_fg, head_mods) = {
                let c = &buf[pos];
                (c.symbol().width(), c.bg, c.fg, c.modifier)
            };
            if sym_w > 1 {
                let end = rx + sym_w;
                let intact = end <= w
                    && (rx + 1..end)
                        .all(|tx| matches!(buf[(area.x + tx as u16, y)].symbol(), " " | ""));
                if intact {
                    let visible_mods = head_mods & VISIBLE_ON_BLANK_MODIFIERS;
                    let reset_unmarked = if head_bg == Color::Reset && visible_mods.is_empty() {
                        0x80
                    } else {
                        0
                    };
                    cur_row[rx] = (sym_w.min(0x7F) as u8) | reset_unmarked;
                    for tx in (rx + 1)..end {
                        covered_tail[tx] = true;
                        let tail = &mut buf[(area.x + tx as u16, y)];
                        tail.set_symbol(" ");
                        tail.set_bg(head_bg);
                        if visible_mods.contains(Modifier::REVERSED) {
                            tail.set_fg(head_fg);
                        }
                        let base_mods = tail.modifier.difference(VISIBLE_ON_BLANK_MODIFIERS);
                        tail.modifier = base_mods | visible_mods;
                    }
                    rx = end;
                    continue;
                }
                buf[pos].set_char(' ');
            }
            rx += 1;
        }

        let prev_row = &mut history.widths[ry * w..(ry + 1) * w];
        for (px, &packed) in prev_row.iter().enumerate() {
            let pw = (packed & 0x7F) as usize;
            if pw <= 1 {
                continue;
            }
            let cur_w = (cur_row[px] & 0x7F) as usize;
            if cur_w >= pw {
                continue;
            }
            let prev_reset_unmarked = (packed & 0x80) != 0;
            if !covered_tail[px] && !prev_reset_unmarked {
                continue;
            }
            let start_tx = px + cur_w.max(1);
            let end_tx = (px + pw).min(w);
            for (tx, &is_tail) in covered_tail.iter().enumerate().take(end_tx).skip(start_tx) {
                if !is_tail {
                    buf[(area.x + tx as u16, y)].set_diff_option(CellDiffOption::AlwaysUpdate);
                }
            }
        }
        prev_row.copy_from_slice(&cur_row);
    }
}

/// Clears `rect` for a floating modal/popup overlay after sanitizing any
/// double-width background glyphs straddling its left or right border (`CS-6.7`).
pub(crate) fn clear_modal_overlay(frame: &mut Frame<'_>, rect: Rect) {
    sanitize_overlay_edges(frame.buffer_mut(), rect);
    frame.render_widget(ratatui::widgets::Clear, rect);
}

/// Centers a `width × height` modal rectangle inside `screen`.
pub(crate) fn centered_modal_rect(screen: Rect, width: u16, height: u16) -> Rect {
    Rect::new(
        screen.x + screen.width.saturating_sub(width) / 2,
        screen.y + screen.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

/// Full-width narrow-viewport modal rectangle starting below the global header/tabs.
pub(crate) fn compact_modal_rect(screen: Rect) -> Rect {
    let top = if screen.height >= 16 {
        screen.y.saturating_add(2)
    } else {
        screen.y.saturating_add(1)
    };
    let height = screen
        .bottom()
        .saturating_sub(top)
        .max(10.min(screen.height));
    Rect::new(screen.x, top, screen.width, height)
}

/// Standard `92% × 90%` centered overlay rectangle shared by large full-screen modals
/// (`Annotate`, `FileHistory`, and desktop `TreeBrowser`) so stacked overlays align cleanly.
pub(crate) fn large_overlay_modal_rect(screen: Rect) -> Rect {
    let width = if screen.width >= 36 {
        ((u32::from(screen.width) * 92) / 100).max(32) as u16
    } else {
        screen.width.saturating_sub(2).max(20)
    }
    .min(screen.width);
    let height = if screen.height >= 14 {
        ((u32::from(screen.height) * 90) / 100).max(12) as u16
    } else {
        screen.height.saturating_sub(2).max(10)
    }
    .min(screen.height);
    centered_modal_rect(screen, width, height)
}

/// Renders an underlined single-line text input row with optional `Ctrl+a` selection highlight.
pub(crate) fn underlined_selectable_input_line(
    prefix: &str,
    shown: &str,
    cursor: &str,
    pad: &str,
    selected_all: bool,
    theme: &ThemePalette,
) -> Line<'static> {
    let input_base = Style::default()
        .fg(theme.fg_bright)
        .bg(theme.bg_panel)
        .add_modifier(Modifier::UNDERLINED);
    if selected_all && !shown.is_empty() {
        Line::from(vec![
            Span::styled(prefix.to_string(), input_base),
            Span::styled(shown.to_string(), input_base.bg(theme.bg_selection_focused)),
            Span::styled(format!("{cursor}{pad}"), input_base),
        ])
    } else {
        Line::from(Span::styled(
            format!("{prefix}{shown}{cursor}{pad}"),
            input_base,
        ))
    }
}

/// Registers a clickable `ModalButton::Cancel` hit target for a right-aligned `[Esc]` hint inside `row_rect`.
pub(crate) fn register_right_esc_cancel(
    ctx: &mut RenderContext<'_>,
    row_rect: Rect,
    esc_label: &str,
    z: u8,
) {
    let esc_w = esc_label.width() as u16;
    if row_rect.width >= esc_w {
        ctx.hit_registry.register(
            Rect::new(row_rect.right().saturating_sub(esc_w), row_rect.y, esc_w, 1),
            z,
            HitTarget::ModalButton(jbgit_core::ModalButton::Cancel),
        );
    }
}
