use jbgit_core::{
    ConsoleLine, ConsoleLineSeverity, GitConsoleEntry, PaneId, SplitAxis, SplitterId,
    classify_console_line,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, RenderContext, ScrollPane};
use crate::hit_test::HitTarget;
use crate::theme::ThemePalette;
use crate::views::{render_pane_frame, render_splitter_divider, row_background, truncate_to_width};
use crate::widgets::scrollbar::{ScrollTarget, scroll_indicator};

/// Total rendered lines in the console output detail pane for `entry`
/// (command header + separator rule + output lines or placeholder line).
pub fn console_entry_total_lines(entry: &GitConsoleEntry) -> usize {
    entry.output_lines.len().max(1) + 2
}

struct ConsoleScrollView {
    total_lines: usize,
    max_scroll: usize,
    scroll: usize,
}

fn console_scroll_view(
    entry: &GitConsoleEntry,
    visible_h: usize,
    current_scroll: usize,
) -> ConsoleScrollView {
    let total_lines = console_entry_total_lines(entry);
    let max_scroll = total_lines.saturating_sub(visible_h);
    let scroll = current_scroll.min(max_scroll);
    ConsoleScrollView {
        total_lines,
        max_scroll,
        scroll,
    }
}

fn severity_style(severity: ConsoleLineSeverity, theme: &ThemePalette) -> Style {
    let fg = match severity {
        ConsoleLineSeverity::Normal | ConsoleLineSeverity::Info => theme.fg_primary,
        ConsoleLineSeverity::Warning => theme.ref_detached.icon,
        ConsoleLineSeverity::Error => theme.status_conflicted,
    };
    Style::default().fg(fg)
}

pub fn render_console_tab(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let split = state.splitters.split(
        area,
        SplitterId::ConsoleMainHorizontal,
        SplitAxis::Horizontal,
    );
    ctx.record_splitter_container(
        SplitterId::ConsoleMainHorizontal,
        SplitAxis::Horizontal,
        split.container,
    );
    if split.collapsed && ctx.focused_pane == PaneId::ConsoleOutputDetail {
        render_output_pane(frame, area, state, ctx);
        return;
    }

    let count_s = state.console.len().to_string();
    let list_sub = state
        .i18n
        .t_fmt("view.console.list_subtitle", &[("count", &count_s)]);
    let list_body = render_pane_frame(
        frame,
        split.first,
        PaneId::ConsoleCommandList,
        &list_sub,
        ctx,
    );
    render_command_list(frame, list_body, state, ctx);

    if !split.collapsed {
        render_splitter_divider(
            frame,
            split.divider,
            SplitterId::ConsoleMainHorizontal,
            SplitAxis::Horizontal,
            ctx,
        );

        render_output_pane(frame, split.second, state, ctx);
    }
}

fn render_output_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
) {
    let detail_sub = state
        .console
        .selected_entry()
        .map(|e| {
            let room = (area.width as usize)
                .saturating_sub(ctx.pane_title(PaneId::ConsoleOutputDetail).width() + 3);
            let time = e.timestamp_label();
            if state
                .console
                .is_startup_report(state.console.selected_idx())
            {
                return time;
            }
            let base = format!("#{} {time}", e.id);
            let visible_h = area.height.saturating_sub(1) as usize;
            let sv = console_scroll_view(e, visible_h, state.console.output_scroll());
            if visible_h > 0 && sv.max_scroll > 0 {
                let start = sv.scroll + 1;
                let end = (sv.scroll + visible_h).min(sv.total_lines);
                let pct = scroll_indicator(sv.scroll, sv.max_scroll, 100);
                let position = format!("L{start}-{end}/{} ({pct}%)", sv.total_lines);
                if base.width() + 2 + position.width() <= room {
                    format!("{base}  {position}")
                } else {
                    let compact = format!("{time} L{start}-{end}/{} {pct}%", sv.total_lines);
                    const MAX_PCT_SUFFIX_WIDTH: usize = " 100%".len();
                    if compact.width() <= room {
                        compact
                    } else if time.width() + MAX_PCT_SUFFIX_WIDTH <= room {
                        format!("{time} {pct}%")
                    } else {
                        format!("{pct}%")
                    }
                }
            } else if base.width() > room {
                time
            } else {
                base
            }
        })
        .unwrap_or_default();
    let out_body = render_pane_frame(frame, area, PaneId::ConsoleOutputDetail, &detail_sub, ctx);
    render_command_output(frame, out_body, state, ctx, classify_console_line);
}

fn render_command_list(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    if state.console.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                state.i18n.t("view.console.empty_list"),
                Style::default().fg(ctx.theme.fg_muted),
            )),
            area,
        );
        return;
    }

    let visible_h = area.height as usize;
    let (area, selected, offset) = ctx.list_scrollbar(
        frame,
        area,
        state.console.len(),
        state.console.selected_idx(),
        ScrollTarget::Commands,
    );

    let focused = ctx.focused_pane == PaneId::ConsoleCommandList;

    for (vis_idx, entry) in state
        .console
        .entries()
        .skip(offset)
        .take(visible_h)
        .enumerate()
    {
        let idx = offset + vis_idx;
        let row_rect = Rect::new(area.x, area.y.saturating_add(vis_idx as u16), area.width, 1);
        let is_sel = idx == selected;

        let is_hovered = matches!(
            ctx.hover_target,
            Some(HitTarget::ConsoleCommandRow { idx: h }) if *h == idx
        );
        let bg = row_background(is_sel, focused, is_hovered, ctx.theme.bg_canvas, ctx.theme);

        let (badge_txt, badge_fg) = match entry.exit_code {
            _ if state.console.is_startup_report(idx) => {
                (" ! ".into(), ctx.theme.status_conflicted)
            }
            None => (
                format!(" {} ", state.spinner_char()),
                ctx.theme.border_focused,
            ),
            Some(0) => (" ✓ ".to_string(), ctx.theme.status_added),
            Some(code) => (format!(" ✗{code} "), ctx.theme.status_conflicted),
        };

        // Give the command enough room to distinguish similar operations.
        // The detail pane still shows the timestamp and full exit status.
        let width = area.width as usize;
        let mut dur = entry
            .duration_ms
            .map(|ms| format!(" {ms}ms "))
            .unwrap_or_default();
        let min_cmd = entry.command_line.width().min(16);
        let room = width.saturating_sub(badge_txt.width() + min_cmd);
        let ts = if room >= 11 + dur.width() {
            format!(" [{}]", entry.timestamp_label())
        } else {
            String::new()
        };
        if room < dur.width() {
            dur.clear();
        }
        let muted = Style::default().fg(ctx.theme.fg_muted);
        let line = Line::from(crate::views::fit_left_right_spans(
            vec![
                Span::styled(ts, muted),
                Span::styled(
                    badge_txt,
                    Style::default().fg(badge_fg).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    entry.command_line.clone(),
                    Style::default().fg(if is_sel {
                        ctx.theme.fg_bright
                    } else {
                        ctx.theme.fg_primary
                    }),
                ),
            ],
            vec![Span::styled(dur, muted)],
            width,
            0,
        ));

        frame.render_widget(
            Paragraph::new(line).style(Style::default().bg(bg)),
            row_rect,
        );
        ctx.hit_registry
            .register(row_rect, 1, HitTarget::ConsoleCommandRow { idx });
    }
}

fn render_command_output(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    mut classify: impl FnMut(&ConsoleLine, Option<i32>) -> ConsoleLineSeverity,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    ctx.hit_registry
        .register(area, 1, HitTarget::ConsoleOutputArea);

    let visible_h = area.height as usize;
    let Some(entry) = state.console.selected_entry() else {
        ctx.record_scroll_bound(ScrollPane::ConsoleOutput, visible_h, 0);
        let mut lines = vec![Line::from(Span::styled(
            state.i18n.t(if state.console.is_empty() {
                "view.console.empty_list"
            } else {
                "view.console.select_prompt"
            }),
            Style::default().fg(ctx.theme.fg_muted),
        ))];
        if let Some((summary, is_err)) = state.git_executable_summary() {
            lines.push(Line::from(""));
            let style = if is_err {
                Style::default()
                    .fg(ctx.theme.status_conflicted)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(ctx.theme.fg_primary)
            };
            lines.push(Line::from(Span::styled(
                format!(
                    " {}",
                    truncate_to_width(&summary, area.width.saturating_sub(1) as usize)
                ),
                style,
            )));
        }
        frame.render_widget(Paragraph::new(lines), area);
        return;
    };

    if state
        .console
        .is_startup_report(state.console.selected_idx())
    {
        // Paths and parse errors can be much wider than a split console pane.
        let width = area.width.saturating_sub(2).max(1) as usize;
        let mut rows = vec![Line::from(entry.command_line.as_str())];
        for line in &entry.output_lines {
            let color = match line.stream {
                jbgit_core::ConsoleStream::Stdout => ctx.theme.fg_bright,
                jbgit_core::ConsoleStream::Stderr => ctx.theme.status_conflicted,
            };
            rows.extend(
                crate::views::wrap_text(&line.text, width)
                    .into_iter()
                    .map(|s| Line::from(Span::styled(s, Style::default().fg(color)))),
            );
        }
        let max_scroll = rows.len().saturating_sub(visible_h);
        let scroll = state.console.output_scroll().min(max_scroll);
        ctx.record_scroll_bound(ScrollPane::ConsoleOutput, visible_h, max_scroll);
        let body = ctx.scrollbar(frame, area, rows.len(), scroll, ScrollPane::ConsoleOutput);
        frame.render_widget(
            Paragraph::new(
                rows.into_iter()
                    .skip(scroll)
                    .take(visible_h)
                    .collect::<Vec<_>>(),
            ),
            body,
        );
        return;
    }

    let ConsoleScrollView {
        total_lines,
        max_scroll,
        scroll,
    } = console_scroll_view(entry, visible_h, state.console.output_scroll());
    ctx.record_scroll_bound(ScrollPane::ConsoleOutput, visible_h, max_scroll);
    let content_area = ctx.scrollbar(frame, area, total_lines, scroll, ScrollPane::ConsoleOutput);

    // Logical rows 0 and 1 are the command and rule. Index directly into the
    // output for the rest so deep scrolls never format off-screen lines.
    let end = (scroll + visible_h).min(total_lines);
    let mut lines = Vec::with_capacity(end - scroll);
    if scroll < 2 {
        let header = command_header(state, ctx.theme, entry, content_area.width as usize);
        lines.extend(header.into_iter().take(end).skip(scroll));
    }
    if end > 2 && !entry.has_output() {
        lines.push(Line::from(Span::styled(
            state.i18n.t("view.console.no_output"),
            Style::default().fg(ctx.theme.fg_muted),
        )));
    } else if end > 2 {
        let visible = &entry.output_lines[scroll.saturating_sub(2)..end - 2];
        lines.extend(visible.iter().map(|line| {
            let severity = classify(line, entry.exit_code);
            Line::from(vec![
                Span::raw(" "),
                Span::styled(line.text.as_str(), severity_style(severity, ctx.theme)),
            ])
        }));
    }
    frame.render_widget(Paragraph::new(lines), content_area);
}

fn command_header(
    state: &AppState,
    theme: &ThemePalette,
    entry: &GitConsoleEntry,
    width: usize,
) -> [Line<'static>; 2] {
    let status = if let Some(code) = entry.exit_code {
        let ms = entry.duration_ms.unwrap_or_default().to_string();
        let color = if code == 0 {
            theme.status_added
        } else {
            theme.status_conflicted
        };
        Span::styled(
            state.i18n.t_fmt(
                "view.console.exit_status",
                &[("code", &code.to_string()), ("ms", &ms)],
            ),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            state
                .i18n
                .t_fmt("view.console.running", &[("spinner", state.spinner_char())]),
            Style::default().fg(theme.border_focused),
        )
    };

    let command = Span::styled(
        format!(
            " $ {}",
            truncate_to_width(&entry.command_line, width.saturating_sub(3))
        ),
        Style::default()
            .fg(theme.fg_bright)
            .add_modifier(Modifier::BOLD),
    );
    let rule = |n: usize| Span::styled("─".repeat(n), Style::default().fg(theme.border_splitter));
    let gap = width.saturating_sub(command.width() + status.width());
    if gap >= 2 {
        [
            Line::from(vec![command, Span::raw(" ".repeat(gap - 1)), status]),
            Line::from(rule(width)),
        ]
    } else {
        // On a narrow split put the status on the rule instead of clipping it.
        let n = width.saturating_sub(status.width() + 2);
        [
            Line::from(command),
            Line::from(vec![rule(n), Span::raw(" "), status]),
        ]
    }
}

#[cfg(test)]
mod tests {
    use chrono::Local;
    use jbgit_core::{ConsoleLine, ConsoleStream, GitConsoleEntry};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    use super::*;
    use crate::config::AppConfig;
    use crate::hit_test::HitTestRegistry;
    use crate::theme::GlyphMode;

    fn make_state(entry: GitConsoleEntry) -> AppState {
        let mut state = AppState::new_with_config(
            std::path::PathBuf::from("."),
            None,
            AppConfig::load_defaults(),
        );
        state.console.push_started(entry);
        state
    }

    fn render_with_theme(
        theme: &ThemePalette,
        w: u16,
        h: u16,
        draw_fn: impl FnOnce(&mut Frame<'_>, Rect, &mut RenderContext<'_>),
    ) -> Buffer {
        let branch_colors = theme.branch_color_manager();
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        let mut hits = HitTestRegistry::new();
        terminal
            .draw(|f| {
                let mut ctx =
                    RenderContext::minimal(theme, GlyphMode::Unicode, &branch_colors, &mut hits);
                draw_fn(f, f.area(), &mut ctx);
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn render_output_with_theme(state: &AppState, theme: &ThemePalette, w: u16, h: u16) -> Buffer {
        render_with_theme(theme, w, h, |f, area, ctx| {
            render_console_tab(f, area, state, ctx);
        })
    }

    fn row_text(buf: &Buffer, y: u16) -> String {
        let mut row = String::new();
        let mut x = 0;
        while x < buf.area.width {
            let symbol = buf[(x, y)].symbol();
            row.push_str(symbol);
            x += symbol.width().max(1) as u16;
        }
        row
    }

    fn find_row_containing(buf: &Buffer, needle: &str) -> Option<(u16, u16)> {
        for y in 0..buf.area.height {
            let line = row_text(buf, y);
            if let Some(byte_idx) = line.find(needle) {
                let col = line[..byte_idx].width() as u16;
                return Some((y, col));
            }
        }
        None
    }

    #[test]
    fn successful_git_pull_renders_chronologically_without_stderr_prefix() {
        let mut entry = GitConsoleEntry {
            id: 1,
            started_at: Local::now(),
            duration_ms: Some(420),
            command_line: "git pull".into(),
            output_lines: Vec::new(),
            exit_code: Some(0),
        };
        entry.push_line(
            ConsoleStream::Stderr,
            "From https://github.com/sxyazi/yazi".into(),
        );
        entry.push_line(
            ConsoleStream::Stderr,
            "   40a91421..d5e4beb6  main       -> origin/main".into(),
        );
        entry.push_line(
            ConsoleStream::Stdout,
            " create mode 100644 yazi-widgets/src/cmp/mod.rs".into(),
        );

        let state = make_state(entry);
        let theme = ThemePalette::darcula(true);
        let buf = render_output_with_theme(&state, &theme, 120, 20);

        let full_text: Vec<String> = (0..buf.area.height).map(|y| row_text(&buf, y)).collect();
        let joined = full_text.join("\n");
        assert!(
            !joined.contains("[stderr]"),
            "unexpected [stderr] in:\n{joined}"
        );

        let (from_y, from_x) = find_row_containing(&buf, "From https://github.com/sxyazi/yazi")
            .expect("missing fetch From line");
        let (range_y, range_x) =
            find_row_containing(&buf, "40a91421..d5e4beb6").expect("missing fetch ref range line");
        let (create_y, create_x) = find_row_containing(&buf, "create mode 100644")
            .expect("missing merge create mode line");

        assert!(
            from_y < range_y && range_y < create_y,
            "expected chronological order (from={from_y}, range={range_y}, create={create_y})"
        );

        assert_eq!(buf[(from_x, from_y)].fg, theme.fg_primary);
        assert_eq!(buf[(range_x, range_y)].fg, theme.fg_primary);
        assert_eq!(buf[(create_x, create_y)].fg, theme.fg_primary);
    }

    #[test]
    fn warnings_and_errors_use_semantic_colors_across_builtin_themes() {
        let mut entry = GitConsoleEntry {
            id: 2,
            started_at: Local::now(),
            duration_ms: Some(150),
            command_line: "git pull".into(),
            output_lines: Vec::new(),
            exit_code: Some(128),
        };
        entry.push_line(
            ConsoleStream::Stderr,
            "warning: pulling without specifying how to reconcile divergent branches".into(),
        );
        entry.push_line(
            ConsoleStream::Stderr,
            "fatal: Not possible to fast-forward, aborting.".into(),
        );

        let state = make_state(entry);
        for theme in [
            ThemePalette::darcula(true),
            ThemePalette::catppuccin_mocha(true),
            ThemePalette::gruvbox_dark(true),
        ] {
            let buf = render_output_with_theme(&state, &theme, 140, 20);
            let (warn_y, warn_x) =
                find_row_containing(&buf, "warning: pulling").expect("missing warning line");
            let (fatal_y, fatal_x) =
                find_row_containing(&buf, "fatal: Not possible").expect("missing fatal line");

            assert_eq!(buf[(warn_x, warn_y)].fg, theme.ref_detached.icon);
            assert_eq!(buf[(fatal_x, fatal_y)].fg, theme.status_conflicted);
            assert_ne!(theme.ref_detached.icon, theme.fg_primary);
            assert_ne!(theme.status_conflicted, theme.fg_primary);
        }
    }

    #[test]
    fn cjk_output_never_overwrites_the_scrollbar_column() {
        let mut state = make_state(GitConsoleEntry {
            id: 7,
            started_at: Local::now(),
            duration_ms: None,
            command_line: "git status".into(),
            output_lines: ["abcd界", "abcde界"]
                .into_iter()
                .map(|text| ConsoleLine {
                    stream: ConsoleStream::Stdout,
                    text: text.into(),
                })
                .collect(),
            exit_code: None,
        });
        state.console.set_output_scroll_for_test(2);
        let buf = render_with_theme(&ThemePalette::darcula(true), 8, 2, |f, area, ctx| {
            render_command_output(f, area, &state, ctx, classify_console_line);
        });
        assert_eq!(buf[(5, 0)].symbol(), "界");
        assert_eq!(buf[(7, 0)].symbol(), "│");
        assert_eq!(buf[(6, 1)].symbol(), " ");
        assert_eq!(buf[(7, 1)].symbol(), "┃");
    }

    #[test]
    fn narrow_output_scrolls_through_header_rule_and_empty_placeholder() {
        let mut state = make_state(GitConsoleEntry {
            id: 6,
            started_at: Local::now(),
            duration_ms: Some(95),
            command_line: "git status --short --branch".into(),
            output_lines: Vec::new(),
            exit_code: Some(128),
        });
        let theme = ThemePalette::darcula(true);
        let list = render_with_theme(&theme, 24, 1, |f, area, ctx| {
            render_command_list(f, area, &state, ctx);
        });
        assert!(row_text(&list, 0).contains("git status"));
        let status = state
            .i18n
            .t_fmt("view.console.exit_status", &[("code", "128"), ("ms", "95")]);
        for (offset, expected) in [
            (0, "$ git status"),
            (1, status.as_str()),
            (2, state.i18n.t("view.console.no_output")),
        ] {
            state.console.set_output_scroll_for_test(offset);
            let buf = render_with_theme(&theme, 24, 1, |f, area, ctx| {
                render_command_output(f, area, &state, ctx, classify_console_line);
            });
            assert!(row_text(&buf, 0).contains(expected), "{buf:?}");
            assert_eq!(buf[(23, 0)].symbol(), "┃");
        }
    }

    #[test]
    fn deep_scroll_renders_only_the_expected_window_with_severity_colors() {
        let mut state = make_state(GitConsoleEntry {
            id: 7,
            started_at: Local::now(),
            duration_ms: Some(100),
            command_line: "git fetch".into(),
            output_lines: (0..10_000)
                .map(|i| ConsoleLine {
                    stream: ConsoleStream::Stderr,
                    text: format!("warning: row-{i}"),
                })
                .collect(),
            exit_code: Some(0),
        });
        let theme = ThemePalette::darcula(true);
        for offset in [0, 1, 2, 9_000, usize::MAX] {
            state.console.set_output_scroll_for_test(offset);
            let mut classified = 0;
            let buf = render_with_theme(&theme, 40, 4, |f, area, ctx| {
                render_command_output(f, area, &state, ctx, |line, code| {
                    classified += 1;
                    classify_console_line(line, code)
                });
            });
            assert_eq!(classified, 2 + offset.min(2), "scroll={offset}");
            for y in 0..4 {
                let logical = offset.min(9_998) + y as usize;
                if logical >= 2 {
                    let expected = format!("warning: row-{}", logical - 2);
                    assert!(row_text(&buf, y).contains(&expected));
                    assert_eq!(buf[(1, y)].fg, theme.ref_detached.icon);
                }
            }
        }
    }

    #[test]
    fn long_output_scroll_clamps_and_slices_output_lines() {
        let entry = GitConsoleEntry {
            id: 3,
            started_at: Local::now(),
            duration_ms: Some(25),
            command_line: "git log".into(),
            output_lines: (0..30)
                .map(|i| ConsoleLine {
                    stream: if i % 2 == 0 {
                        ConsoleStream::Stdout
                    } else {
                        ConsoleStream::Stderr
                    },
                    text: format!("entry-{i:02}"),
                })
                .collect(),
            exit_code: Some(0),
        };
        let mut state = make_state(entry);
        state.console.set_output_scroll_for_test(999);

        let theme = ThemePalette::darcula(true);
        let buf = render_with_theme(&theme, 80, 10, |f, area, ctx| {
            render_command_output(f, area, &state, ctx, classify_console_line);
        });
        let last_row = row_text(&buf, 9);
        assert!(
            last_row.contains("entry-29"),
            "expected last row to clamp to entry-29, got: {last_row}"
        );
        assert!(
            find_row_containing(&buf, "entry-00").is_none(),
            "expected early lines to be scrolled out of viewport"
        );
    }

    #[test]
    fn short_output_hides_scroll_indicator_and_scrollbar() {
        let entry = GitConsoleEntry {
            id: 4,
            started_at: Local::now(),
            duration_ms: Some(10),
            command_line: "git status".into(),
            output_lines: (0..4)
                .map(|i| ConsoleLine {
                    stream: ConsoleStream::Stdout,
                    text: format!("short-{i}"),
                })
                .collect(),
            exit_code: Some(0),
        };
        let state = make_state(entry);
        let theme = ThemePalette::darcula(true);
        let buf = render_output_with_theme(&state, &theme, 120, 20);
        let header_row = row_text(&buf, 0);
        assert!(
            !header_row.contains('%'),
            "short output should not show percentage: {header_row}"
        );
        for y in 1..buf.area.height {
            let sym = buf[(buf.area.width - 1, y)].symbol();
            assert_ne!(sym, "┃", "unexpected scrollbar thumb at row {y}");
            assert_ne!(sym, "│", "unexpected scrollbar track at row {y}");
        }
    }

    #[test]
    fn narrow_console_keeps_the_selected_timestamp_and_reserves_100_for_the_end() {
        let theme = ThemePalette::darcula(true);
        for lang in ["en-US", "zh-CN"] {
            let mut state = AppState::new_with_config(".".into(), None, AppConfig::load_defaults());
            state.i18n = std::sync::Arc::new(crate::i18n::I18n::load(lang, None));
            for id in 1..=2 {
                state.console.push_started(GitConsoleEntry {
                    id,
                    started_at: Local::now() + chrono::Duration::seconds(id as i64),
                    duration_ms: Some(95),
                    command_line: "git status --short --branch".into(),
                    output_lines: (0..1000)
                        .map(|i| ConsoleLine {
                            stream: ConsoleStream::Stdout,
                            text: format!("row-{i}"),
                        })
                        .collect(),
                    exit_code: Some(0),
                });
            }
            let render_tab = |state: &AppState, w: u16, h: u16| {
                let branch_colors = theme.branch_color_manager();
                let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
                let mut hits = HitTestRegistry::new();
                terminal
                    .draw(|f| {
                        let mut ctx = RenderContext::minimal(
                            &theme,
                            GlyphMode::Unicode,
                            &branch_colors,
                            &mut hits,
                        );
                        ctx.i18n = Some(&state.i18n);
                        render_console_tab(f, f.area(), state, &mut ctx);
                    })
                    .unwrap();
                terminal.backend().buffer().clone()
            };
            for selected in [0, 1] {
                state.console.select_row(selected);
                let time = state.console.selected_entry().unwrap().timestamp_label();
                for (scroll, pct, last, thumb) in
                    [(993, "99%", "row-998", "│"), (994, "100%", "row-999", "┃")]
                {
                    state.console.set_output_scroll_for_test(scroll);
                    let buf = render_tab(&state, 49, 9);
                    let header = row_text(&buf, 0);
                    assert!(
                        header.contains(&time) && header.contains(pct),
                        "{lang}: {header}"
                    );
                    assert!(row_text(&buf, 8).contains(last));
                    assert_eq!(buf[(48, 8)].symbol(), thumb);
                }
                // Mid-tier compact format: `{time} L{start}-{end}/{total} {pct}%` without `#id`.
                state.console.set_output_scroll_for_test(993);
                let mid = render_tab(&state, 66, 9);
                let mid_header = row_text(&mid, 0);
                assert!(
                    mid_header.contains(&format!("{time} L994-1001/1002 99%")),
                    "{lang}: {mid_header}"
                );
                // Short output whose `#id HH:MM:SS` exceeds room degrades to `HH:MM:SS`.
                state.console.set_output_scroll_for_test(0);
                let entry = &mut state.console.entries_mut_for_test()[selected];
                entry.id = 100_000;
                entry.output_lines.truncate(2);
                let short_buf = render_tab(&state, 49, 9);
                let short_header = row_text(&short_buf, 0);
                assert!(short_header.contains(&time), "{lang}: {short_header}");
                assert!(!short_header.contains("#100000"), "{lang}: {short_header}");
                assert!(!short_header.contains('%'), "{lang}: {short_header}");
            }
        }
    }

    #[test]
    fn long_output_renders_percentage_and_scrollbar_thumb() {
        let entry = GitConsoleEntry {
            id: 5,
            started_at: Local::now(),
            duration_ms: Some(30),
            command_line: "git pull".into(),
            output_lines: (0..60)
                .map(|i| ConsoleLine {
                    stream: ConsoleStream::Stdout,
                    text: format!("line-{i:02}"),
                })
                .collect(),
            exit_code: Some(0),
        };
        let mut state = make_state(entry);
        let theme = ThemePalette::darcula(true);

        // At top -> 0% and thumb starts at top of output body (row 1).
        let buf_top = render_output_with_theme(&state, &theme, 120, 20);
        let header_top = row_text(&buf_top, 0);
        assert!(
            header_top.contains("(0%)"),
            "expected (0%) in header: {header_top}"
        );
        assert_eq!(buf_top[(119, 1)].symbol(), "┃");

        // At bottom -> 100% and thumb reaches bottom row (row 19).
        state.console.set_output_scroll_for_test(usize::MAX);
        let buf_bot = render_output_with_theme(&state, &theme, 120, 20);
        let header_bot = row_text(&buf_bot, 0);
        assert!(
            header_bot.contains("(100%)"),
            "expected (100%) in header: {header_bot}"
        );
        assert_eq!(buf_bot[(119, 19)].symbol(), "┃");
    }
}
