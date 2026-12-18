use jbgit_core::{
    ChangeNodeId, PaneId, SplitAxis, SplitterId, StageNodeKind, StageTreeRowKind, TreeId,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, RenderContext};
use crate::hit_test::{CommitOptionKind, HitTarget, StageToolbarButton};
use crate::views::commit_diff::render_stage_diff_workbench;
use crate::views::{
    fit_left_right_spans, render_pane_frame, render_splitter_divider, render_toolbar,
    row_background, truncate_to_width,
};
use crate::widgets::scrollbar::ScrollTarget;

pub fn render_commit_tab(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let diff_collapsed = state.stage_workbench.diff_collapsed();
    let (left_area, right_area, main_divider, main_container, main_collapsed) = if diff_collapsed {
        (area, Rect::ZERO, Rect::ZERO, area, true)
    } else {
        let main_split = state.splitters.split(
            area,
            SplitterId::CommitMainHorizontal,
            SplitAxis::Horizontal,
        );
        ctx.record_splitter_container(
            SplitterId::CommitMainHorizontal,
            SplitAxis::Horizontal,
            main_split.container,
        );
        (
            main_split.first,
            main_split.second,
            main_split.divider,
            main_split.container,
            main_split.collapsed,
        )
    };
    let _ = main_container;

    let left_split = state.splitters.split(
        left_area,
        SplitterId::CommitLeftVertical,
        SplitAxis::Vertical,
    );
    ctx.record_splitter_container(
        SplitterId::CommitLeftVertical,
        SplitAxis::Vertical,
        left_split.container,
    );

    let total_changes = state
        .stage_workbench
        .status()
        .map_or(0, |s| s.total_changes());
    let total_s = total_changes.to_string();
    let changes_sub = state
        .i18n
        .t_fmt("view.commit.files_count", &[("count", &total_s)]);
    let changes_body = render_pane_frame(
        frame,
        left_split.first,
        PaneId::CommitChangesTree,
        &changes_sub,
        ctx,
    );
    render_stage_tree_pane(frame, changes_body, state, ctx);

    if !left_split.collapsed {
        render_splitter_divider(
            frame,
            left_split.divider,
            SplitterId::CommitLeftVertical,
            SplitAxis::Vertical,
            ctx,
        );

        let staged_count = state.stage_workbench.status().map_or(0, |s| s.staged.len());
        let staged_s = staged_count.to_string();
        let commit_sub = if state.stage_workbench.amend() {
            state.i18n.t("view.commit.amend_head").to_string()
        } else {
            state
                .i18n
                .t_fmt("view.commit.staged_count", &[("count", &staged_s)])
        };
        let msg_body = render_pane_frame(
            frame,
            left_split.second,
            PaneId::CommitMessageEditor,
            &commit_sub,
            ctx,
        );
        render_commit_panel(frame, msg_body, state, ctx);
    }

    if !main_collapsed {
        render_splitter_divider(
            frame,
            main_divider,
            SplitterId::CommitMainHorizontal,
            SplitAxis::Horizontal,
            ctx,
        );
        render_stage_diff_workbench(frame, right_area, state, ctx);
    }
}

fn render_stage_tree_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let toolbar_rect = Rect::new(area.x, area.y, area.width, 1);
    render_stage_toolbar(frame, toolbar_rect, state, ctx);

    let list_area = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    );
    if list_area.height == 0 {
        return;
    }

    let Some(status) = state.stage_workbench.status() else {
        frame.render_widget(
            Paragraph::new(Span::styled(
                state.i18n.t("view.commit.loading_stage"),
                Style::default().fg(ctx.theme.fg_muted),
            )),
            list_area,
        );
        return;
    };

    let rows = state.stage_workbench.rows();
    if rows.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                state.i18n.t("view.commit.working_clean"),
                Style::default().fg(ctx.theme.fg_muted),
            )),
            list_area,
        );
        return;
    }

    let visible_h = list_area.height as usize;
    let (list_area, selected, offset) = ctx.list_scrollbar(
        frame,
        list_area,
        rows.len(),
        state.stage_workbench.selected_idx(),
        ScrollTarget::Stage,
    );
    let focused = ctx.focused_pane == PaneId::CommitChangesTree;
    let glyphs = ctx.glyph_mode.symbols();

    for (vis_idx, row_idx) in (offset..rows.len()).take(visible_h).enumerate() {
        let row = &rows[row_idx];
        let row_rect = Rect::new(
            list_area.x,
            list_area.y.saturating_add(vis_idx as u16),
            list_area.width,
            1,
        );
        let is_sel =
            row_idx == selected || state.stage_workbench.multi_selected().contains(&row.key);
        let is_hovered = matches!(
            ctx.hover_target,
            Some(HitTarget::ChangesTreeNode { node_id, .. }) if node_id.0 as usize == row_idx
        );
        let bg = row_background(is_sel, focused, is_hovered, ctx.theme.bg_canvas, ctx.theme);
        let indent = "  ".repeat(row.depth as usize);

        let mut left: Vec<Span<'static>> = vec![Span::raw(format!(" {indent}"))];
        let mut right: Vec<Span<'static>> = Vec::new();
        let mut hover_action: Option<(&'static str, ratatui::style::Color)> = None;
        let mut resolve_pill_w = 0u16;

        match &row.kind {
            StageTreeRowKind::Group { kind, file_count } => {
                let arrow = if row.expanded {
                    glyphs.tree_expanded
                } else {
                    glyphs.tree_collapsed
                };
                // Group headings stay neutral: the file rows below already carry
                // status color, so only an unresolved conflict earns an accent.
                let title_fg = match kind {
                    StageNodeKind::Conflicted => ctx.theme.status_conflicted,
                    StageNodeKind::Staged | StageNodeKind::Unstaged | StageNodeKind::Untracked => {
                        ctx.theme.fg_bright
                    }
                    StageNodeKind::Ignored | StageNodeKind::AmendCommit => ctx.theme.fg_muted,
                };
                left.push(Span::styled(
                    format!("{arrow} "),
                    Style::default().fg(ctx.theme.fg_muted),
                ));
                let group_title = if *kind == StageNodeKind::AmendCommit {
                    let sha = state
                        .stage_workbench
                        .amend_preview()
                        .map(|p| p.short_sha.as_str())
                        .unwrap_or("");
                    state
                        .i18n
                        .t_fmt("view.commit.group.amend_commit", &[("sha", sha)])
                } else {
                    state.i18n.stage_group_title(*kind).to_string()
                };
                left.push(Span::styled(
                    group_title,
                    Style::default().fg(title_fg).add_modifier(Modifier::BOLD),
                ));
                left.push(Span::styled(
                    format!(" ({file_count})"),
                    Style::default().fg(ctx.theme.fg_muted),
                ));
                if *kind == StageNodeKind::Conflicted {
                    let pill = state.i18n.t("view.commit.resolve_pill").to_string();
                    resolve_pill_w = pill.width() as u16;
                    right.push(Span::styled(
                        pill,
                        Style::default()
                            .fg(ctx.theme.fg_bright)
                            .bg(ctx.theme.status_conflicted)
                            .add_modifier(Modifier::BOLD),
                    ));
                } else if is_hovered {
                    if kind.can_stage() {
                        hover_action = Some((" [+] ", ctx.theme.status_added));
                    } else if kind.can_unstage() {
                        hover_action = Some((" [-] ", ctx.theme.status_untracked));
                    }
                }
            }
            StageTreeRowKind::Dir {
                group_kind,
                file_count,
                ..
            } => {
                let arrow = if row.expanded {
                    glyphs.tree_expanded
                } else {
                    glyphs.tree_collapsed
                };
                left.push(Span::styled(
                    format!("{arrow} {} ", glyphs.files.folder),
                    Style::default().fg(ctx.theme.fg_muted),
                ));
                left.push(Span::styled(
                    row.label.clone(),
                    Style::default().fg(ctx.theme.fg_primary),
                ));
                right.push(Span::styled(
                    format!("{file_count} "),
                    Style::default().fg(ctx.theme.fg_muted),
                ));
                if is_hovered {
                    if group_kind.can_stage() {
                        hover_action = Some((" [+] ", ctx.theme.status_added));
                    } else if group_kind.can_unstage() {
                        hover_action = Some((" [-] ", ctx.theme.status_untracked));
                    }
                }
            }
            StageTreeRowKind::File {
                group_kind,
                path,
                old_path,
                status_kind,
                conflict_label,
                submodule,
            } => {
                let fg_kind = ctx.theme.status_color(*status_kind);
                left.push(Span::styled(
                    format!("{} ", status_kind.badge_char()),
                    Style::default().fg(fg_kind).add_modifier(Modifier::BOLD),
                ));
                let (icon, icon_fg) = if submodule.is_some() {
                    (glyphs.files.submodule, ctx.theme.fg_accent_link)
                } else {
                    (glyphs.file_icon(path), ctx.theme.fg_muted)
                };
                left.push(Span::styled(
                    format!("{icon} "),
                    Style::default().fg(icon_fg),
                ));
                left.push(Span::styled(
                    row.label.clone(),
                    Style::default().fg(if is_sel { ctx.theme.fg_bright } else { fg_kind }),
                ));
                if let Some(old) = old_path {
                    left.push(Span::styled(
                        format!(" ← {}", old.rsplit('/').next().unwrap_or(old)),
                        Style::default().fg(ctx.theme.fg_muted),
                    ));
                }
                if let Some(sub_state) = submodule {
                    let badge_key = match (
                        sub_state.uninitialized,
                        sub_state.new_commits,
                        sub_state.dirty_workdir,
                    ) {
                        (true, _, _) => "view.commit.submodule_uninitialized",
                        (false, true, true) => "view.commit.submodule_new_and_dirty",
                        (false, true, false) => "view.commit.submodule_new_commits",
                        (false, false, true) => "view.commit.submodule_dirty_workdir",
                        (false, false, false) => "view.commit.submodule_tag",
                    };
                    right.push(Span::styled(
                        format!("{} ", state.i18n.t(badge_key)),
                        Style::default().fg(ctx.theme.fg_muted),
                    ));
                } else if let Some(clabel) = conflict_label {
                    let is_rev = state
                        .repo_snapshot
                        .as_deref()
                        .is_some_and(|s| jbgit_core::is_reverse_conflict_state(&s.state));
                    let shown_label = if is_rev {
                        match clabel.as_str() {
                            "Deleted by Them" => "Deleted by Us",
                            "Deleted by Us" => "Deleted by Them",
                            "Added by Us" => "Added by Them",
                            "Added by Them" => "Added by Us",
                            other => other,
                        }
                    } else {
                        clabel.as_str()
                    };
                    right.push(Span::styled(
                        format!("{shown_label} "),
                        Style::default().fg(ctx.theme.status_conflicted),
                    ));
                } else if is_hovered {
                    if group_kind.can_stage() {
                        hover_action = Some((" [+] ", ctx.theme.status_added));
                    } else if group_kind.can_unstage() {
                        hover_action = Some((" [-] ", ctx.theme.status_untracked));
                    }
                }
            }
            StageTreeRowKind::AmendFile {
                path,
                old_path,
                status_kind,
            } => {
                left.push(Span::styled(
                    format!("{} {} ", status_kind.badge_char(), glyphs.file_icon(path)),
                    Style::default().fg(ctx.theme.fg_muted),
                ));
                left.push(Span::styled(
                    row.label.clone(),
                    Style::default().fg(ctx.theme.fg_muted),
                ));
                if let Some(old) = old_path {
                    left.push(Span::styled(
                        format!(" ← {}", old.rsplit('/').next().unwrap_or(old)),
                        Style::default().fg(ctx.theme.fg_muted),
                    ));
                }
            }
        }

        let mut hover_btn_w = 0u16;
        if let Some((sym, col)) = hover_action {
            hover_btn_w = sym.width() as u16;
            right.push(Span::styled(
                sym,
                Style::default()
                    .fg(col)
                    .bg(ctx.theme.bg_elevated)
                    .add_modifier(Modifier::BOLD),
            ));
        }

        let spans = fit_left_right_spans(left, right, row_rect.width as usize, 0);
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
            row_rect,
        );

        ctx.hit_registry.register(
            row_rect,
            2,
            HitTarget::ChangesTreeNode {
                tree_id: TreeId(0),
                node_id: ChangeNodeId(row_idx as u32),
                on_hover_action_icon: false,
            },
        );
        if resolve_pill_w > 0 && row_rect.width >= resolve_pill_w {
            let rx = row_rect.right().saturating_sub(resolve_pill_w);
            ctx.hit_registry.register(
                Rect::new(rx, row_rect.y, resolve_pill_w, 1),
                4,
                HitTarget::StageResolveConflicts,
            );
        }
        if hover_btn_w > 0 && row_rect.width >= hover_btn_w {
            let hx = row_rect.right().saturating_sub(hover_btn_w);
            ctx.hit_registry.register(
                Rect::new(hx, row_rect.y, hover_btn_w, 1),
                4,
                HitTarget::ChangesTreeNode {
                    tree_id: TreeId(0),
                    node_id: ChangeNodeId(row_idx as u32),
                    on_hover_action_icon: true,
                },
            );
        }
    }
    let _ = status;
}

fn render_stage_toolbar(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
) {
    let sw = &state.stage_workbench;
    let tracked_btn = state.i18n.t("view.commit.toolbar_tracked");
    let stash_btn = state.i18n.t("view.commit.toolbar_stash");
    let dir_btn = state.i18n.t("view.commit.toolbar_dir");
    let diff_btn = state.i18n.t("view.commit.toolbar_diff");
    let buttons = [
        (" ↻ ", false, StageToolbarButton::Refresh),
        (tracked_btn, false, StageToolbarButton::StageAllTracked),
        (stash_btn, false, StageToolbarButton::Stash),
        (
            dir_btn,
            sw.tree_opts().group_by_dir,
            StageToolbarButton::GroupByDir,
        ),
        (
            diff_btn,
            !sw.diff_collapsed(),
            StageToolbarButton::ToggleDiff,
        ),
        (
            " ⚙ ",
            sw.tree_opts().show_ignored,
            StageToolbarButton::Options,
        ),
    ];

    render_toolbar(frame, area, ctx, 3, &buttons, HitTarget::StageToolbar);
}

fn render_commit_panel(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let sw = &state.stage_workbench;
    let mut y = area.y;
    let bottom = area.bottom();

    // Row 0..N: Commit options checkboxes + GPG + history + author toggle
    // (wraps onto 2 lines on narrow panes when enough vertical space is available)
    if y < bottom {
        let max_opt_rows = if bottom.saturating_sub(y) >= 6 { 2 } else { 1 };
        let opt_rect = Rect::new(area.x, y, area.width, max_opt_rows);
        let used = render_commit_options_row(frame, opt_rect, sw, ctx);
        y += used;
    }

    // Optional Author override row
    if sw.show_author_input() && y < bottom {
        let auth_rect = Rect::new(area.x, y, area.width, 1);
        let prefix = format!(" {}: ", state.i18n.t("view.commit.author"));
        let cursor = if sw.editing_author() { "▏" } else { "" };
        let val = if sw.author_input().is_empty() && !sw.editing_author() {
            state.i18n.t("view.commit.author_placeholder")
        } else {
            sw.author_input()
        };
        let line = Line::from(vec![
            Span::styled(prefix, Style::default().fg(ctx.theme.fg_muted)),
            Span::styled(
                format!(
                    "{}{cursor}",
                    truncate_to_width(val, area.width.saturating_sub(11) as usize)
                ),
                Style::default().fg(if sw.editing_author() {
                    ctx.theme.fg_bright
                } else {
                    ctx.theme.fg_primary
                }),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(line).style(Style::default().bg(ctx.theme.bg_elevated)),
            auth_rect,
        );
        ctx.hit_registry.register(
            auth_rect,
            3,
            HitTarget::CommitOption(CommitOptionKind::AuthorInput),
        );
        y += 1;

        if sw.editing_author()
            && y < bottom
            && let Some((suggestion, idx, total)) =
                sw.active_author_suggestion(state.repo_snapshot.as_deref())
        {
            let sug_rect = Rect::new(area.x, y, area.width, 1);
            let counter = format!(" ({}/{total} Tab/↑↓)", idx + 1);
            let avail = area.width.saturating_sub(counter.width() as u16 + 4) as usize;
            let sug_line = Line::from(vec![
                Span::styled("   ↳ ", Style::default().fg(ctx.theme.fg_accent_link)),
                Span::styled(
                    truncate_to_width(&suggestion, avail),
                    Style::default().fg(ctx.theme.fg_bright),
                ),
                Span::styled(counter, Style::default().fg(ctx.theme.fg_muted)),
            ]);
            frame.render_widget(
                Paragraph::new(sug_line).style(Style::default().bg(ctx.theme.bg_panel)),
                sug_rect,
            );
            ctx.hit_registry.register(
                sug_rect,
                3,
                HitTarget::CommitOption(CommitOptionKind::AuthorSuggestion),
            );
            y += 1;
        }
    }

    // Reserve bottom rows for Action buttons (and optional Undo Commit / Progress banner)
    let reserve_banner = u16::from(sw.last_commit_banner().is_some() || sw.commit_in_progress());
    // The progress banner replaces the buttons until the commit finishes.
    let reserve_btns = u16::from(!sw.commit_in_progress() && y + 1 < bottom);
    let editor_h = bottom
        .saturating_sub(y)
        .saturating_sub(reserve_btns + reserve_banner);

    if editor_h > 0 {
        let ed_rect = Rect::new(area.x, y, area.width, editor_h);
        render_commit_message_editor(frame, ed_rect, state, ctx);
        y += editor_h;
    }

    if reserve_btns > 0 && y < bottom {
        let btn_rect = Rect::new(area.x, y, area.width, 1);
        render_commit_buttons_row(frame, btn_rect, state, ctx);
        y += 1;
    }

    if reserve_banner > 0 && y < bottom {
        let banner_rect = Rect::new(area.x, y, area.width, 1);
        if sw.commit_in_progress() {
            let spinner_s = state.spinner_char().to_string();
            let line = Line::from(Span::styled(
                state
                    .i18n
                    .t_fmt("view.commit.running_hooks", &[("spinner", &spinner_s)]),
                Style::default().fg(ctx.theme.border_focused),
            ));
            frame.render_widget(
                Paragraph::new(line).style(Style::default().bg(ctx.theme.bg_panel)),
                banner_rect,
            );
        } else if let Some(banner) = sw.last_commit_banner() {
            let left = vec![Span::styled(
                format!(" ✓ {}", banner.summary),
                Style::default().fg(ctx.theme.status_added),
            )];
            let undo_label = state.i18n.t("view.commit.undo_commit_btn").to_string();
            let right = if banner.can_undo {
                vec![Span::styled(
                    undo_label.clone(),
                    Style::default()
                        .fg(ctx.theme.fg_accent_link)
                        .bg(ctx.theme.bg_elevated)
                        .add_modifier(Modifier::BOLD),
                )]
            } else {
                Vec::new()
            };
            let spans = fit_left_right_spans(left, right, banner_rect.width as usize, 0);
            frame.render_widget(
                Paragraph::new(Line::from(spans)).style(Style::default().bg(ctx.theme.bg_panel)),
                banner_rect,
            );
            if banner.can_undo && banner_rect.width >= undo_label.width() as u16 {
                let ux = banner_rect
                    .right()
                    .saturating_sub(undo_label.width() as u16);
                ctx.hit_registry.register(
                    Rect::new(ux, banner_rect.y, undo_label.width() as u16, 1),
                    4,
                    HitTarget::UndoCommitButton,
                );
            }
        }
    }
}

fn render_commit_options_row(
    frame: &mut Frame<'_>,
    area: Rect,
    sw: &crate::stage_view::CommitWorkbench,
    ctx: &mut RenderContext<'_>,
) -> u16 {
    let chk = |on: bool| if on { "x" } else { " " };
    let has_hooks = sw.precheck().has_commit_hooks;
    let hooks_text = if has_hooks {
        format!(" [{}] {} ", chk(sw.run_hooks()), ctx.t("view.commit.hooks"))
    } else {
        format!(" [-] {} ", ctx.t("view.commit.hooks_none"))
    };
    let items = [
        (
            format!(
                " [{}] {} ",
                chk(sw.amend()),
                ctx.t("view.commit.amend_checkbox")
            ),
            sw.amend(),
            false,
            CommitOptionKind::Amend,
        ),
        (
            format!(
                " [{}] {} ",
                chk(sw.signoff()),
                ctx.t("view.commit.sign_off")
            ),
            sw.signoff(),
            false,
            CommitOptionKind::Signoff,
        ),
        (
            format!(
                " [{}] {} ",
                chk(sw.allow_empty()),
                ctx.t("view.commit.allow_empty")
            ),
            sw.allow_empty(),
            false,
            CommitOptionKind::AllowEmpty,
        ),
        (
            hooks_text,
            has_hooks && sw.run_hooks(),
            !has_hooks,
            CommitOptionKind::RunHooks,
        ),
        (
            {
                let (mark, state_lbl) = match sw.gpg_sign() {
                    Some(true) => ("x", ctx.t("view.commit.gpg_sign_on")),
                    Some(false) => ("-", ctx.t("view.commit.gpg_sign_off")),
                    None => {
                        if sw.precheck().gpg_sign {
                            ("·", ctx.t("view.commit.gpg_sign_auto_on"))
                        } else {
                            ("·", ctx.t("view.commit.gpg_sign_auto_off"))
                        }
                    }
                };
                format!(" [{mark}] {state_lbl} ")
            },
            sw.gpg_sign() == Some(true) || (sw.gpg_sign().is_none() && sw.precheck().gpg_sign),
            sw.gpg_sign() == Some(false),
            CommitOptionKind::GpgSign,
        ),
        (
            format!(" {} ", ctx.t("view.commit.author")),
            sw.show_author_input(),
            false,
            CommitOptionKind::AuthorToggle,
        ),
        (" ◷ ".to_string(), false, false, CommitOptionKind::History),
        (
            ctx.t("view.commit.external_editor_btn").to_string(),
            false,
            false,
            CommitOptionKind::ExternalEditor,
        ),
    ];

    let mut placements: Vec<(u16, u16, u16, String, bool, bool, CommitOptionKind)> = Vec::new();
    let mut x = area.x;
    let mut row_off: u16 = 0;
    for (text, active, disabled, kind) in items {
        let w = text.width() as u16;
        if x > area.x && x + w > area.right() {
            if row_off + 1 < area.height {
                row_off += 1;
                x = area.x;
            } else {
                continue;
            }
        }
        if x + w > area.right() {
            continue;
        }
        placements.push((x, area.y + row_off, w, text, active, disabled, kind));
        x += w;
    }
    let used_rows = (row_off + 1).min(area.height.max(1));
    frame.render_widget(
        Paragraph::new("").style(Style::default().bg(ctx.theme.bg_panel)),
        Rect::new(area.x, area.y, area.width, used_rows),
    );
    for (px, py, w, text, active, disabled, kind) in placements {
        let rect = Rect::new(px, py, w, 1);
        let style = if disabled {
            Style::default()
                .fg(ctx.theme.fg_muted)
                .bg(ctx.theme.bg_panel)
                .add_modifier(Modifier::DIM)
        } else if active {
            Style::default()
                .fg(ctx.theme.fg_bright)
                .bg(ctx.theme.bg_selection_unfocused)
        } else {
            Style::default()
                .fg(ctx.theme.fg_muted)
                .bg(ctx.theme.bg_panel)
        };
        frame.render_widget(Paragraph::new(Span::styled(text, style)), rect);
        ctx.hit_registry
            .register(rect, 3, HitTarget::CommitOption(kind));
    }
    used_rows
}

fn render_commit_message_editor(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
) {
    let sw = &state.stage_workbench;
    let ed = sw.editor();
    let focused = ctx.focused_pane == PaneId::CommitMessageEditor && !sw.editing_author();
    ctx.hit_registry
        .register(area, 2, HitTarget::CommitEditorArea);

    let bg = if sw.empty_message_error() {
        ctx.theme.diff_del_bg
    } else if focused {
        ctx.theme.bg_elevated
    } else {
        ctx.theme.bg_canvas
    };
    frame.render_widget(Paragraph::new("").style(Style::default().bg(bg)), area);

    // Reserve 1 top row for subject ruler / blank-line hint when area.height >= 2
    let (ruler_h, text_area) = if area.height >= 2 {
        (
            1u16,
            Rect::new(area.x, area.y + 1, area.width, area.height - 1),
        )
    } else {
        (0u16, area)
    };

    if ruler_h > 0 {
        let subj_len = ed.subject_char_count();
        let len_color = if subj_len > 72 {
            ctx.theme.status_conflicted
        } else if subj_len > 50 {
            ctx.theme.ref_head.icon
        } else {
            ctx.theme.fg_muted
        };
        let hint_text = if sw.empty_message_error() {
            state.i18n.t("view.commit.msg_err_empty")
        } else if ed.needs_blank_second_line_hint() {
            state.i18n.t("view.commit.msg_hint_blank")
        } else if ed.is_empty() {
            state.i18n.t("view.commit.msg_hint_empty")
        } else {
            state.i18n.t("view.commit.msg_hint_body")
        };
        let mut left = Vec::new();
        if focused && !sw.empty_message_error() {
            left.push(Span::styled(
                state.i18n.t("view.commit.msg_editing_badge").to_string(),
                Style::default()
                    .fg(ctx.theme.fg_bright)
                    .bg(ctx.theme.bg_selection_focused)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        left.push(Span::styled(
            hint_text.to_string(),
            Style::default().fg(if sw.empty_message_error() {
                ctx.theme.status_conflicted
            } else {
                ctx.theme.fg_muted
            }),
        ));
        let comment_char = sw.precheck().comment_char;
        let has_overlong_body =
            ed.lines.iter().skip(1).any(|l| {
                !l.starts_with(comment_char) && l.width() > jbgit_core::COMMIT_BODY_MAX_WIDTH
            });
        let reformat_btn = state.i18n.t("view.commit.reformat_btn").to_string();
        let subj_counter = format!("{subj_len}/50 ");
        let mut right = Vec::new();
        if has_overlong_body {
            right.push(Span::styled(
                format!("{reformat_btn} "),
                Style::default()
                    .fg(ctx.theme.ref_head.icon)
                    .add_modifier(Modifier::BOLD),
            ));
        } else if ed.lines.len() > 1 {
            right.push(Span::styled(
                format!("{reformat_btn} "),
                Style::default().fg(ctx.theme.fg_muted),
            ));
        }
        right.push(Span::styled(
            subj_counter.clone(),
            Style::default().fg(len_color),
        ));
        let spans = fit_left_right_spans(left, right, area.width as usize, 0);
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(ctx.theme.bg_panel)),
            Rect::new(area.x, area.y, area.width, 1),
        );
        if ed.lines.len() > 1 {
            let btn_w = reformat_btn.width() as u16;
            let counter_w = subj_counter.width() as u16;
            if area.width > btn_w + counter_w + 1 {
                let bx = area.right().saturating_sub(counter_w + btn_w + 1);
                ctx.hit_registry.register(
                    Rect::new(bx, area.y, btn_w, 1),
                    4,
                    HitTarget::CommitOption(CommitOptionKind::Reformat),
                );
            }
        }
    }

    if text_area.height == 0 || text_area.width <= 2 {
        return;
    }

    let h = text_area.height as usize;
    // Keep the leading accent and the end-of-line caret cell separate from
    // the scrollbar. Only a soft-wrapped overflow needs a second layout.
    let ((wrapped, (cur_row, cur_col)), total) =
        crate::widgets::scrollbar::wrapped_layout(text_area, ed.lines.len(), |width| {
            let layout = ed.visual_wrapped_lines(width - 2);
            let count = layout.0.len();
            (layout, count)
        });
    let scroll = ed.viewport_for_rows(wrapped.len(), cur_row, h).offset();
    let text_area = ctx.scrollbar(frame, text_area, total, scroll, ScrollTarget::CommitEditor);
    ctx.record_commit_editor_viewport(usize::from(text_area.width - 2), h);

    for vis_y in 0..h {
        let row_idx = scroll + vis_y;
        let line_rect = Rect::new(text_area.x, text_area.y + vis_y as u16, text_area.width, 1);
        // Register the row actually shown, including the scroll offset but not the ruler.
        ctx.hit_registry.register(
            line_rect,
            3,
            HitTarget::CommitEditorLine {
                visual_row: row_idx,
                text_x: line_rect.x + 1,
            },
        );
        let lead = if focused {
            Span::styled("▏", Style::default().fg(ctx.theme.border_focused))
        } else {
            Span::raw(" ")
        };

        let Some(wl) = wrapped.get(row_idx) else {
            if focused {
                frame.render_widget(
                    Paragraph::new(Line::from(lead)).style(Style::default().bg(bg)),
                    line_rect,
                );
            }
            continue;
        };

        let comment_char = sw.precheck().comment_char;
        let logical_line_text = ed
            .lines
            .get(wl.logical_line)
            .map(String::as_str)
            .unwrap_or("");
        let is_comment = logical_line_text.starts_with(comment_char);
        let is_overlong_body = wl.logical_line >= 1
            && !is_comment
            && logical_line_text.width() > jbgit_core::COMMIT_BODY_MAX_WIDTH;
        let text_fg = if is_comment {
            ctx.theme.fg_muted
        } else if is_overlong_body {
            ctx.theme.ref_head.icon
        } else if wl.logical_line == 0 {
            ctx.theme.fg_bright
        } else {
            ctx.theme.fg_primary
        };

        let mut spans = vec![lead];
        if focused && ed.selected_all && !ed.is_empty() {
            spans.push(Span::styled(
                wl.text.clone(),
                Style::default()
                    .fg(ctx.theme.fg_bright)
                    .bg(ctx.theme.bg_selection_focused),
            ));
        } else if focused && row_idx == cur_row {
            let (before, after_char, rest) = split_at_visual_col(&wl.text, cur_col);
            spans.push(Span::styled(before, Style::default().fg(text_fg)));
            let cursor_ch = after_char.unwrap_or(" ");
            spans.push(Span::styled(
                cursor_ch,
                Style::default()
                    .fg(ctx.theme.bg_canvas)
                    .bg(ctx.theme.fg_bright)
                    .add_modifier(Modifier::BOLD),
            ));
            if !rest.is_empty() {
                spans.push(Span::styled(rest, Style::default().fg(text_fg)));
            }
        } else {
            spans.push(Span::styled(wl.text.clone(), Style::default().fg(text_fg)));
        }

        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
            line_rect,
        );
    }
}

fn split_at_visual_col(text: &str, target_col: usize) -> (String, Option<&str>, String) {
    use unicode_width::UnicodeWidthChar;
    let mut w = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if w >= target_col {
            let next_b = byte_idx + ch.len_utf8();
            return (
                text[..byte_idx].to_string(),
                Some(&text[byte_idx..next_b]),
                text[next_b..].to_string(),
            );
        }
        w += ch.width().unwrap_or(0);
    }
    (text.to_string(), None, String::new())
}

fn render_commit_buttons_row(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
) {
    frame.render_widget(
        Paragraph::new("").style(Style::default().bg(ctx.theme.bg_panel)),
        area,
    );
    let sw = &state.stage_workbench;
    let commit_label = if sw.amend() {
        state.i18n.t("view.commit.amend_commit_btn")
    } else {
        state.i18n.t("view.commit.commit_btn")
    };
    let push_label = state.i18n.t("view.commit.commit_push_btn");

    let mut x = area.x.saturating_add(1);
    let cw = commit_label.width() as u16;
    if x + cw <= area.right() {
        let rect = Rect::new(x, area.y, cw, 1);
        frame.render_widget(
            Paragraph::new(Span::styled(
                commit_label,
                Style::default()
                    .fg(ctx.theme.fg_bright)
                    .bg(ctx.theme.border_focused)
                    .add_modifier(Modifier::BOLD),
            )),
            rect,
        );
        ctx.hit_registry
            .register(rect, 4, HitTarget::CommitButton { and_push: false });
        x += cw + 1;
    }

    let pw = push_label.width() as u16;
    if x + pw <= area.right() {
        let rect = Rect::new(x, area.y, pw, 1);
        frame.render_widget(
            Paragraph::new(Span::styled(
                push_label,
                Style::default()
                    .fg(ctx.theme.fg_primary)
                    .bg(ctx.theme.bg_elevated),
            )),
            rect,
        );
        ctx.hit_registry
            .register(rect, 4, HitTarget::CommitButton { and_push: true });
    }
}
