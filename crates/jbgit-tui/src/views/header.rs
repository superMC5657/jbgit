use jbgit_core::WorkspaceTab;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, RenderContext};
use crate::hit_test::HitTarget;

pub fn render_top_header(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let bg = ctx.theme.bg_panel;
    let spinner = if state.has_active_tasks() {
        format!(" {} ", state.spinner_char())
    } else {
        String::new()
    };
    let refresh_btn = " ↻ ";
    let glyph_btn = format!(" {} ", ctx.glyph_mode.label());
    let help_btn = " ? ";
    let spinner_w = spinner.width() as u16;
    let right_w = spinner_w + (refresh_btn.width() + glyph_btn.width() + help_btn.width()) as u16;
    let left_budget = area.width.saturating_sub(right_w) as usize;
    let mut spans: Vec<Span<'_>> = Vec::new();

    let repo_name = state
        .repo_snapshot
        .as_ref()
        .map(|s| s.repo_name.as_str())
        .or_else(|| state.repo_path_display.file_name().and_then(|s| s.to_str()))
        .unwrap_or("jbgit");

    // Repository padding, dropdown indicator and the gap before the branch.
    let error_width = state
        .status_notice
        .as_deref()
        .filter(|_| state.is_status_notice_error())
        .map_or(0, |msg| {
            (msg.width() + 5).min(left_budget.saturating_sub(24))
        });
    let mut names_budget = left_budget.saturating_sub(5 + error_width);
    let mut gap = " ";
    // (offset within the pill, width) of the `↓N` behind counter.
    let mut behind_badge: Option<(u16, u16)> = None;
    let state_banner = state
        .repo_snapshot
        .as_ref()
        .and_then(|snap| localized_state_banner(&snap.state, &state.i18n));
    let mut has_ongoing_pill = false;
    let (pill_text, pill_fg, pill_bg) = if let Some(snap) = &state.repo_snapshot {
        let ongoing = match &snap.state {
            jbgit_core::RepositoryState::Rebase { progress, .. }
            | jbgit_core::RepositoryState::RebaseInteractive { progress, .. }
            | jbgit_core::RepositoryState::RebaseMerge { progress, .. } => Some(match progress {
                Some((c, t)) => {
                    let c_s = c.to_string();
                    let t_s = t.to_string();
                    state.i18n.t_fmt(
                        "banner.header_rebasing_progress",
                        &[("cur", &c_s), ("total", &t_s)],
                    )
                }
                None => state.i18n.t("banner.header_rebasing").to_string(),
            }),
            jbgit_core::RepositoryState::Merge => {
                Some(state.i18n.t("banner.header_merging").to_string())
            }
            jbgit_core::RepositoryState::CherryPick => {
                Some(state.i18n.t("banner.header_cherry_picking").to_string())
            }
            jbgit_core::RepositoryState::Revert => {
                Some(state.i18n.t("banner.header_reverting").to_string())
            }
            _ => None,
        }
        .unwrap_or_default();
        has_ongoing_pill = !ongoing.is_empty();
        // States without a pill label (Detached, Bisect) rely on the banner,
        // so reserve its width before sizing names instead of letting it clip.
        let required_banner_w = if has_ongoing_pill {
            0
        } else {
            state_banner.as_ref().map_or(0, |b| b.width() + 3)
        };
        // During an operation keep enough of both names to identify the
        // working tree. Give back the toolbar and then the gap if necessary.
        let mut reserve_pill = |min_pill: usize| {
            let needed = min_pill + repo_name.width().min(12) + required_banner_w;
            if names_budget < needed {
                names_budget = area.width.saturating_sub(5) as usize;
                if names_budget < needed {
                    gap = "";
                    names_budget = area.width.saturating_sub(4) as usize;
                }
            }
            names_budget = names_budget.saturating_sub(required_banner_w);
        };
        if let Some(branch) = &snap.head_branch {
            let unborn = if snap.is_unborn_head {
                state.i18n.t("view.header.unborn")
            } else {
                ""
            };
            let ahead_behind = snap
                .refs
                .iter()
                .find(|r| r.is_head && &r.name == branch)
                .and_then(|r| r.ahead_behind);
            let glyphs = ctx.glyph_mode.symbols();
            let ab_suffix = glyphs.format_ahead_behind(ahead_behind);
            let fixed =
                glyphs.head.width() + 5 + unborn.width() + ab_suffix.width() + ongoing.width();
            if has_ongoing_pill || required_banner_w > 0 {
                reserve_pill(fixed + branch.width().min(7));
            }
            let available = names_budget.saturating_sub(fixed);
            let branch_budget = available - repo_name.width().min(available / 2);
            let branch = crate::views::truncate_to_width(branch, branch_budget.max(1));
            if let Some((ahead, behind)) = ahead_behind
                && behind > 0
            {
                let prefix = format!(" {} {}{}", glyphs.head, branch, unborn);
                let ahead_part = glyphs.format_ahead_behind(Some((ahead, 0)));
                let behind_part = glyphs.format_ahead_behind(Some((0, behind)));
                behind_badge = Some((
                    (prefix.width() + ahead_part.width()) as u16,
                    behind_part.width() as u16,
                ));
            }
            (
                format!(
                    " {} {}{}{}{} ▾ ",
                    ctx.glyph_mode.symbols().head,
                    branch,
                    unborn,
                    ab_suffix,
                    ongoing
                ),
                ctx.theme.ref_head.pill_fg,
                ctx.theme.ref_head.pill_bg,
            )
        } else {
            let short = snap
                .head_oid
                .map(|o| o.short())
                .unwrap_or_else(|| state.i18n.t("view.header.detached").to_string());
            let pill = format!(
                " {} {short}{ongoing} ▾ ",
                ctx.glyph_mode.symbols().detached_head
            );
            if has_ongoing_pill || required_banner_w > 0 {
                reserve_pill(pill.width());
            }
            (
                pill,
                ctx.theme.ref_detached.pill_fg,
                ctx.theme.ref_detached.pill_bg,
            )
        }
    } else if state.is_unattached_workspace() {
        (
            state.i18n.t("view.header.no_repo").to_string(),
            ctx.theme.status_untracked,
            ctx.theme.bg_elevated,
        )
    } else {
        (
            state.i18n.t("view.header.loading").to_string(),
            ctx.theme.fg_muted,
            ctx.theme.bg_elevated,
        )
    };

    let repo_hovered = ctx.hover_target == Some(&HitTarget::HeaderRepoName);
    let repo_bg = if repo_hovered { ctx.theme.bg_hover } else { bg };
    let caret_fg = if repo_hovered {
        ctx.theme.fg_bright
    } else {
        ctx.theme.fg_muted
    };

    // Reserve space for the branch and toolbar before measuring click targets.
    let repo_budget = names_budget.saturating_sub(pill_text.width()).max(1);
    let repo_name_part = format!(
        " {} ",
        crate::views::truncate_to_width(repo_name, repo_budget)
    );
    let caret_part = "▾ ";
    let repo_label_w = (repo_name_part.width() + caret_part.width()) as u16;
    spans.push(Span::styled(
        repo_name_part,
        Style::default()
            .fg(ctx.theme.fg_bright)
            .bg(repo_bg)
            .add_modifier(Modifier::BOLD),
    ));
    spans.push(Span::styled(
        caret_part,
        Style::default().fg(caret_fg).bg(repo_bg),
    ));
    // Clicking the repository name opens the repository switcher.
    ctx.hit_registry.register(
        Rect::new(area.x, area.y, repo_label_w.min(area.width), 1),
        5,
        HitTarget::HeaderRepoName,
    );
    spans.push(Span::styled(gap, Style::default().bg(bg)));

    let branch_start_x = area.x.saturating_add(span_width(&spans));
    let pill_w = pill_text.width() as u16;
    let branch_hovered = matches!(
        ctx.hover_target,
        Some(HitTarget::BranchWidgetPill | HitTarget::HeaderBehindBadge)
    );
    let pill_style = if branch_hovered {
        Style::default()
            .fg(ctx.theme.fg_bright)
            .bg(ctx.theme.bg_hover)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
    } else {
        Style::default()
            .fg(pill_fg)
            .bg(pill_bg)
            .add_modifier(Modifier::BOLD)
    };
    spans.push(Span::styled(pill_text, pill_style));
    if branch_start_x < area.x.saturating_add(area.width) {
        let w = pill_w.min(
            area.x
                .saturating_add(area.width)
                .saturating_sub(branch_start_x),
        );
        ctx.hit_registry.register(
            Rect::new(branch_start_x, area.y, w, 1),
            5,
            HitTarget::BranchWidgetPill,
        );
        if let Some((off, bw)) = behind_badge
            && off + bw <= w
        {
            ctx.hit_registry.register(
                Rect::new(branch_start_x + off, area.y, bw, 1),
                6,
                HitTarget::HeaderBehindBadge,
            );
        }
    }

    if let Some(banner) = state_banner
        // States without a pill label always show their banner; redundant
        // banners only appear when the toolbar still fits.
        && (!has_ongoing_pill || span_width(&spans) as usize + banner.width() + 3 <= left_budget)
    {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            format!(" {banner} "),
            Style::default()
                .fg(ctx.theme.fg_bright)
                .bg(ctx.theme.status_conflicted)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let base_left_w = span_width(&spans);
    let notice_max = area
        .width
        .saturating_sub(base_left_w)
        .saturating_sub(right_w)
        .saturating_sub(1);

    if notice_max >= 3 {
        if let Some(err) = &state.repo_error {
            let combined = match &state.status_notice {
                Some(notice) if state.is_status_notice_error() => format!("  ✕ {notice}  {err}"),
                _ => format!("  {err}"),
            };
            let text = crate::views::truncate_to_width(&combined, notice_max as usize);
            spans.push(Span::styled(
                text,
                Style::default().fg(ctx.theme.status_untracked),
            ));
        } else if let Some(notice) = &state.status_notice {
            let (raw, color) = if state.is_status_notice_error() {
                (format!("  ✕ {notice}"), ctx.theme.status_conflicted)
            } else {
                (format!("  {notice}"), ctx.theme.fg_accent_link)
            };
            let text = crate::views::truncate_to_width(&raw, notice_max as usize);
            spans.push(Span::styled(text, Style::default().fg(color)));
        }
    }

    let left_w = span_width(&spans);

    if area.width >= left_w.saturating_add(right_w) {
        let pad = area.width.saturating_sub(left_w).saturating_sub(right_w);
        spans.push(Span::styled(
            " ".repeat(pad as usize),
            Style::default().bg(bg),
        ));

        if !spinner.is_empty() {
            spans.push(Span::styled(
                spinner,
                Style::default().fg(ctx.theme.border_focused).bg(bg),
            ));
        }

        let rx = area
            .x
            .saturating_add(area.width)
            .saturating_sub(right_w)
            .saturating_add(spinner_w);
        ctx.hit_registry.register(
            Rect::new(rx, area.y, refresh_btn.width() as u16, 1),
            5,
            HitTarget::HeaderRefreshButton,
        );
        spans.push(Span::styled(
            refresh_btn,
            Style::default()
                .fg(ctx.theme.fg_primary)
                .bg(ctx.theme.bg_elevated),
        ));

        let gx = rx.saturating_add(refresh_btn.width() as u16);
        ctx.hit_registry.register(
            Rect::new(gx, area.y, glyph_btn.width() as u16, 1),
            5,
            HitTarget::HeaderGlyphButton,
        );
        spans.push(Span::styled(
            glyph_btn.clone(),
            Style::default().fg(ctx.theme.fg_muted).bg(bg),
        ));

        let hx = gx.saturating_add(glyph_btn.width() as u16);
        ctx.hit_registry.register(
            Rect::new(hx, area.y, help_btn.width() as u16, 1),
            5,
            HitTarget::HeaderHelpButton,
        );
        spans.push(Span::styled(
            help_btn,
            Style::default()
                .fg(ctx.theme.fg_accent_link)
                .bg(ctx.theme.bg_elevated),
        ));
    }

    let line = Paragraph::new(Line::from(spans)).style(Style::default().bg(bg));
    frame.render_widget(line, area);
}

pub fn render_tab_bar(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let mut spans: Vec<Span<'_>> = Vec::new();
    let mut cursor_x = area.x;

    let tabs = WorkspaceTab::ALL.map(|tab| {
        let (key, count) = match tab {
            WorkspaceTab::Commit => (
                "tabs.commit",
                state
                    .stage_workbench
                    .status()
                    .map_or(0, |s| s.total_changes()),
            ),
            WorkspaceTab::Log => ("tabs.log", 0),
            WorkspaceTab::Stash => ("tabs.stash", 0),
            WorkspaceTab::Console => ("tabs.console", state.console.len()),
        };
        let suffix = if count > 0 {
            format!(" ({count})")
        } else {
            String::new()
        };
        (tab, state.i18n.t(key), suffix)
    });
    // Drop counts before shrinking labels. At the minimum width the four
    // numeric shortcuts still have separate, fully visible click targets.
    let width = area.width as usize;
    let labels_w: usize = tabs.iter().map(|(_, name, _)| name.width() + 6).sum();
    let counts_w: usize = tabs.iter().map(|(_, _, suffix)| suffix.len()).sum();
    let compact = labels_w > width;
    let show_counts = labels_w + counts_w <= width;
    let compact_w = labels_w.saturating_sub(2 * tabs.len());
    let name_budget = (width / tabs.len()).saturating_sub(4);
    for (tab, tab_name, suffix) in tabs {
        let active = state.active_tab == tab;
        let label = if compact {
            let name = if compact_w <= width {
                tab_name.to_string()
            } else {
                crate::views::truncate_to_width(tab_name, name_budget)
            };
            format!(" {} {name} ", tab.index())
        } else {
            let count = if show_counts { suffix.as_str() } else { "" };
            format!(" [{}] {tab_name}{count} ", tab.index())
        };
        let w = label.width() as u16;
        let style = if active {
            Style::default()
                .fg(ctx.theme.fg_bright)
                .bg(ctx.theme.bg_selection_focused)
                .add_modifier(Modifier::BOLD)
        } else if ctx.hover_target == Some(&HitTarget::ToolTab(tab)) {
            Style::default()
                .fg(ctx.theme.fg_bright)
                .bg(ctx.theme.bg_hover)
        } else {
            Style::default()
                .fg(ctx.theme.fg_muted)
                .bg(ctx.theme.bg_panel)
        };

        spans.push(Span::styled(label, style));
        if cursor_x < area.x.saturating_add(area.width) {
            let clamped_w = w.min(area.x.saturating_add(area.width).saturating_sub(cursor_x));
            ctx.hit_registry.register(
                Rect::new(cursor_x, area.y, clamped_w, 1),
                5,
                HitTarget::ToolTab(tab),
            );
        }
        cursor_x = cursor_x.saturating_add(w);
    }

    let line = Paragraph::new(Line::from(spans)).style(Style::default().bg(ctx.theme.bg_panel));
    frame.render_widget(line, area);
}

fn localized_state_banner(
    st: &jbgit_core::RepositoryState,
    i18n: &crate::i18n::I18n,
) -> Option<String> {
    let format_rebase =
        |prefix: &str, progress: Option<(usize, usize)>, branch: Option<&str>| match (
            branch, progress,
        ) {
            (Some(b), Some((cur, total))) => format!("{prefix} {b} ({cur}/{total})"),
            (Some(b), None) => format!("{prefix} {b}"),
            (None, Some((cur, total))) => format!("{prefix} ({cur}/{total})"),
            (None, None) => prefix.to_string(),
        };
    match st {
        jbgit_core::RepositoryState::Clean => None,
        jbgit_core::RepositoryState::Detached => Some(i18n.t("ongoing.state_detached").to_string()),
        jbgit_core::RepositoryState::Merge => Some(i18n.t("ongoing.state_merging").to_string()),
        jbgit_core::RepositoryState::CherryPick => {
            Some(i18n.t("ongoing.state_cherry_picking").to_string())
        }
        jbgit_core::RepositoryState::Revert => Some(i18n.t("ongoing.state_reverting").to_string()),
        jbgit_core::RepositoryState::Bisect => Some(i18n.t("ongoing.state_bisecting").to_string()),
        jbgit_core::RepositoryState::Rebase { progress, branch } => Some(format_rebase(
            i18n.t("ongoing.state_rebasing"),
            *progress,
            branch.as_deref(),
        )),
        jbgit_core::RepositoryState::RebaseInteractive { progress, branch } => Some(format_rebase(
            i18n.t("ongoing.state_rebasing_i"),
            *progress,
            branch.as_deref(),
        )),
        jbgit_core::RepositoryState::RebaseMerge { progress, branch } => Some(format_rebase(
            i18n.t("ongoing.state_rebasing"),
            *progress,
            branch.as_deref(),
        )),
    }
}

fn span_width(spans: &[Span<'_>]) -> u16 {
    spans.iter().map(|s| s.content.width() as u16).sum()
}
