use std::sync::Arc;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
use jbgit_core::{GitOp, ModalButton, PaneId, WorkspaceTab};
use jbgit_engine::{StageDiffKey, StageDiffSide, TaskRequest};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use crate::app::{Action, ModalLayer, PopupKind};
use crate::config::{KeymapConfig, KeymapPreset, keymap_config::KeymapConfigOverlay};
use crate::dialogs::Dialog;
use crate::hit_test::HitTarget;
use crate::input::route_terminal_event;
use crate::keymap::KeyAction;
use crate::keymap::help::{HelpRow, build_help_rows};

use super::{TestSession, find_item, oid, row_text, screen_text, snapshot};

#[test]
fn dynamic_footer_tracks_focus_and_keymap_overrides() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    let buf = ts.render(140, 40);
    let log_footer = screen_text(&buf);
    assert!(log_footer.contains("Filter"), "{log_footer}");
    assert!(log_footer.contains("Checkout"), "{log_footer}");
    assert!(log_footer.contains("Help"), "{log_footer}");

    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));
    let buf = ts.render(140, 40);
    let commit_footer = screen_text(&buf);
    assert!(commit_footer.contains("Space"), "{commit_footer}");
    assert!(commit_footer.contains("Stage"), "{commit_footer}");

    let ov: KeymapConfigOverlay = toml::from_str(
        r#"
[commit]
prepend_keymap = [
    { on = "S", run = "toggle_stage" },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&ov);
    let buf = ts.render(140, 40);
    let updated_footer = screen_text(&buf);
    assert!(updated_footer.contains(" S "), "{updated_footer}");
}

#[test]
fn footer_hints_match_active_mode_dock_stash_and_console_probe() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);

    // 1. LogDetailsDiff in Commit Details mode (diff_preview = false) must NOT show diff-only hints
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogDetailsDiff));
    ts.state_mut().log.details.diff_preview = false;
    let buf = ts.render(140, 40);
    let details_footer = row_text(&buf, 39);
    assert!(details_footer.contains("Diff"), "{details_footer}");
    assert!(!details_footer.contains("Dock"), "{details_footer}");
    assert!(!details_footer.contains("Split"), "{details_footer}");
    assert!(!details_footer.contains("Context"), "{details_footer}");
    assert!(!details_footer.contains("Hunk"), "{details_footer}");

    // 2. LogDetailsDiff in Diff Preview mode (diff_preview = true) shows core diff hints
    //    while keeping rarely used layout toggles hidden unless opted in via show_hint = true.
    ts.state_mut().log.details.diff_preview = true;
    let buf = ts.render(140, 40);
    let diff_footer = row_text(&buf, 39);
    assert!(diff_footer.contains("Hunk"), "{diff_footer}");
    assert!(diff_footer.contains("File"), "{diff_footer}");
    assert!(diff_footer.contains("Zoom"), "{diff_footer}");
    assert!(!diff_footer.contains("Dock"), "{diff_footer}");
    assert!(diff_footer.contains("Split"), "{diff_footer}");
    assert!(!diff_footer.contains("Context"), "{diff_footer}");

    let dock_ov: KeymapConfigOverlay = toml::from_str(
        r#"
[diff]
prepend_keymap = [
    { on = "m", run = "cycle_diff_dock", show_hint = true },
]
"#,
    )
    .unwrap();
    let mut opt_ts = TestSession::with_snapshot(snapshot());
    opt_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    opt_ts.state_mut().config.keymap.merge_overlay(&dock_ov);
    opt_ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    opt_ts.dispatch(Action::FocusPane(PaneId::LogDetailsDiff));
    opt_ts.state_mut().log.details.diff_preview = true;
    let buf = opt_ts.render(140, 40);
    let opt_in_footer = row_text(&buf, 39);
    assert!(opt_in_footer.contains(" m "), "{opt_in_footer}");
    assert!(opt_in_footer.contains("Dock"), "{opt_in_footer}");

    // 3. CommitDiffPreview shows Stage / Hunk / Zoom / Back (`Esc`) without rare `Context`
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    let buf = ts.render(160, 40);
    let commit_diff_footer = row_text(&buf, 39);
    assert!(commit_diff_footer.contains("Stage"), "{commit_diff_footer}");
    assert!(commit_diff_footer.contains("Hunk"), "{commit_diff_footer}");
    assert!(commit_diff_footer.contains("Esc"), "{commit_diff_footer}");
    assert!(
        !commit_diff_footer.contains("Context"),
        "{commit_diff_footer}"
    );

    // 4. CommitMessageEditor shows Commit / Edit / Esc without rare `Sign-off`
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    let buf = ts.render(140, 40);
    let msg_footer = row_text(&buf, 39);
    assert!(msg_footer.contains("Commit"), "{msg_footer}");
    assert!(msg_footer.contains("Edit"), "{msg_footer}");
    assert!(!msg_footer.contains("Sign-off"), "{msg_footer}");

    // 5. StashDiffPreview does NOT advertise ghost Zoom and shows Hunk / File without rare `Group`
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Stash));
    ts.dispatch(Action::FocusPane(PaneId::StashDiffPreview));
    let buf = ts.render(140, 40);
    let stash_footer = row_text(&buf, 39);
    assert!(!stash_footer.contains("Zoom"), "{stash_footer}");
    assert!(stash_footer.contains("Hunk"), "{stash_footer}");
    assert!(stash_footer.contains("File"), "{stash_footer}");
    assert!(!stash_footer.contains("Group"), "{stash_footer}");
    ts.send_key(KeyCode::Char('f'), KeyModifiers::NONE);
    assert!(!ts.state().log.details.diff.zoomed);

    // 6. ConsoleCommandList `p` actually triggers status probe instead of global git_pull
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    ts.dispatch(Action::FocusPane(PaneId::ConsoleCommandList));
    let buf = ts.render(140, 40);
    let console_footer = row_text(&buf, 39);
    assert!(console_footer.contains(" p "), "{console_footer}");
    assert!(console_footer.contains("Status"), "{console_footer}");
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Char('p'), KeyModifiers::NONE);
    let reqs = ts.take_requests();
    assert!(
        reqs.iter().any(|(r, _)| matches!(
            r,
            TaskRequest::RunGitCli { args, .. } if args.first().map(String::as_str) == Some("status")
        )),
        "expected RunGitCli(status), got {reqs:?}"
    );
}

#[test]
fn which_key_popup_appears_on_prefix_and_dismisses() {
    let mut ts = TestSession::with_snapshot(snapshot());
    let chord_ov: crate::config::KeymapConfigOverlay = toml::from_str(
        r#"
[global]
prepend_keymap = [
    { on = [ "g", "b" ], run = "toggle_branches_popup" },
]
[log]
key_bindings = [
    { on = [ "g", "g" ], run = "goto_top" },
    { on = [ "g", "r" ], run = "goto_revision" },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&chord_ov);
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));

    ts.send_key(KeyCode::Char('g'), KeyModifiers::NONE);
    assert_eq!(ts.state().pending_keys.len(), 1);
    let buf = ts.render(140, 40);
    let txt = screen_text(&buf);
    assert!(txt.contains("g +"), "{txt}");
    assert!(txt.contains("Esc cancel"), "{txt}");

    // Second key completes the sequence and closes Which-Key.
    ts.send_key(KeyCode::Char('g'), KeyModifiers::NONE);
    assert!(ts.state().pending_keys.is_empty());
    let buf = ts.render(140, 40);
    let txt_after = screen_text(&buf);
    assert!(!txt_after.contains("g +"), "{txt_after}");

    // Pressing Esc cancels a pending chord cleanly.
    ts.send_key(KeyCode::Char('g'), KeyModifiers::NONE);
    assert_eq!(ts.state().pending_keys.len(), 1);
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(ts.state().pending_keys.is_empty());
}

#[test]
fn shortcuts_help_palette_filters_and_executes_selected_action() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));

    ts.send_key(KeyCode::Char('?'), KeyModifiers::SHIFT);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ShortcutsHelp { .. })
    ));

    ts.type_str("palette");
    let buf = ts.render(120, 40);
    let txt = screen_text(&buf);
    assert!(txt.contains("palette"), "{txt}");

    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::PalettePreview)
    ));
}

#[test]
fn palette_click_selects_without_running_and_enter_uses_the_clicked_row() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.send_key(KeyCode::Char('?'), KeyModifiers::SHIFT);
    ts.type_str("tab_");
    let rows = build_help_rows(ts.state(), "tab_");
    let idx = rows
        .iter()
        .position(|row| {
            matches!(
                row,
                HelpRow::Entry {
                    run: Some(KeyAction::TabConsole),
                    ..
                }
            )
        })
        .unwrap();
    assert_ne!(idx, crate::keymap::first_help_entry(&rows));
    let _ = ts.render(80, 24);
    let rect = ts.region_of(|target| matches!(target, HitTarget::HelpRow(i) if *i == idx));
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), rect.x + 1, rect.y);
    assert_eq!(ts.state().active_tab, WorkspaceTab::Log);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ShortcutsHelp { selected, .. }) if *selected == idx
    ));
    ts.send_mouse(MouseEventKind::ScrollUp, rect.x + 1, rect.y);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ShortcutsHelp { selected, .. }) if *selected < idx
    ));
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), rect.x + 1, rect.y);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(ts.state().active_tab, WorkspaceTab::Console);
    assert!(ts.state().modal_stack.is_empty());
}

#[test]
fn palette_hints_use_text_input_navigation_instead_of_search_characters() {
    let mut ts = TestSession::with_snapshot(snapshot());
    let bindings: KeymapConfigOverlay = toml::from_str(
        r#"
[text_input]
prepend_keymap = [
    { on = "<F6>", run = "text_move_up" },
    { on = "<F7>", run = "text_move_down" },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&bindings);
    ts.send_key(KeyCode::Char('?'), KeyModifiers::SHIFT);
    let text = screen_text(&ts.render(120, 40));
    assert!(text.contains("F6/F7"), "{text}");
    ts.type_str("jk");
    assert!(
        matches!(ts.state().modal_stack.last(), Some(ModalLayer::ShortcutsHelp { query, .. }) if query == "jk")
    );
}

#[test]
fn palette_enter_on_empty_results_preserves_query_and_warns_about_unavailable_actions() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.send_key(KeyCode::Char('?'), KeyModifiers::SHIFT);
    ts.type_str("not_a_matching_action");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ShortcutsHelp { query, .. }) if query == "not_a_matching_action"
    ));
    let text = screen_text(&ts.render(80, 24));
    assert!(text.contains("Clear search"), "{text}");
    ts.send_key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    ts.type_str("stash_pop");
    let text = screen_text(&ts.render(80, 24));
    assert!(text.contains("Not available here"), "{text}");
    assert!(ts.take_git_ops().is_empty());
}

#[test]
fn jetbrains_tree_speed_search_preserves_context_menu_dot_and_vim_diff_menu_shows_su() {
    // 1. JetBrains preset: `.` on LogBranchesTree opens context menu instead of speed search.
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Jetbrains);
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    let _ = ts.render(140, 40);

    ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
    assert!(
        matches!(
            ts.state().modal_stack.last(),
            Some(ModalLayer::ContextMenu { .. })
        ),
        "expected context menu on '.' under jetbrains preset"
    );
    ts.dispatch(Action::PopContextMenus);

    ts.type_str("main");
    assert_eq!(ts.state().log.branches.query, "main");

    // 2. Vim preset: stage_diff_menu_items displays `s` and `u` separately.
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Vim);
    let diff_menu = crate::menus::stage_diff_menu_items(ts.state());
    assert_eq!(
        find_item(&diff_menu, "Stage Hunk or Lines")
            .shortcut
            .as_deref(),
        Some("s")
    );
    assert_eq!(
        find_item(&diff_menu, "Unstage Hunk or Lines")
            .shortcut
            .as_deref(),
        Some("u")
    );
}

#[test]
fn zh_cn_reset_dialog_and_collapsed_branches_stripe_align_cjk_widths() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().i18n = Arc::new(crate::i18n::I18n::load("zh-CN", None));

    // Reset dialog flags must start at the exact same display column in zh-CN.
    let dlg = crate::dialogs::reset_dialog(oid(9), "修复对齐", "main", &ts.state().i18n);
    let Dialog::Choice(choice) = dlg else {
        panic!("expected ChoiceDialog");
    };
    let flag_cols: Vec<usize> = choice
        .options
        .iter()
        .map(|o| {
            let prefix = o.label.split("--").next().unwrap();
            prefix.width()
        })
        .collect();
    assert!(
        flag_cols.windows(2).all(|w| w[0] == w[1]),
        "reset mode flags misaligned: {flag_cols:?}"
    );

    // Collapsed branches stripe renders `"分支"` cleanly into a 2-column area.
    let mut term = Terminal::new(TestBackend::new(2, 6)).unwrap();
    let mut hit_registry = crate::hit_test::HitTestRegistry::default();
    let state = ts.state();
    let mut ctx = crate::app::RenderContext {
        theme: &state.theme,
        glyph_mode: state.glyph_mode,
        branch_colors: &state.branch_colors,
        hit_registry: &mut hit_registry,
        focused_pane: PaneId::LogCommitTable,
        hover_target: None,
        dragging_splitter: None,
        scrollbar_drag: None,
        list_offsets: None,
        list_selections: None,
        graph_renderer: None,
        i18n: Some(&state.i18n),
        config: Some(&state.config),
        scroll_bounds: None,
        commit_editor_viewport: None,
        splitter_containers: None,
    };
    term.draw(|frame| {
        crate::views::log_branches::render_branches_stripe(frame, Rect::new(0, 0, 2, 6), &mut ctx);
    })
    .unwrap();
    let buf = term.backend().buffer();
    assert_eq!(buf[(0, 1)].symbol(), "分");
    assert_eq!(buf[(0, 2)].symbol(), "支");
}

#[test]
fn footer_and_help_respect_amend_readonly_author_edit_speed_search_and_console_detail() {
    // 1. CommitDiffPreview in Amend read-only mode hides write-only pills and help entries
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    ts.state_mut()
        .stage_workbench
        .set_diff_key_for_test(Some(StageDiffKey {
            path: "a.rs".into(),
            old_path: None,
            side: StageDiffSide::AmendCommit,
            context: jbgit_core::DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        }));
    let buf = ts.render(160, 40);
    let amend_footer = row_text(&buf, 39);
    assert!(amend_footer.contains("Hunk"), "{amend_footer}");
    assert!(amend_footer.contains("File"), "{amend_footer}");
    assert!(amend_footer.contains("Esc"), "{amend_footer}");
    assert!(!amend_footer.contains("Stage"), "{amend_footer}");
    assert!(!amend_footer.contains("Rollback"), "{amend_footer}");
    assert!(!amend_footer.contains("Visual"), "{amend_footer}");
    assert!(!amend_footer.contains("3-Way"), "{amend_footer}");
    let help_rows = build_help_rows(ts.state(), "");
    let ctx_rows: Vec<&HelpRow> = help_rows
        .iter()
        .skip(1)
        .take_while(|r| !matches!(r, HelpRow::Section(_)))
        .collect();
    let has_ctx_action = |action: KeyAction| {
        ctx_rows.iter().any(|r| {
            matches!(
                r,
                HelpRow::Entry {
                    run: Some(run),
                    ..
                } if *run == action
            )
        })
    };
    assert!(!has_ctx_action(KeyAction::RollbackSelection));
    assert!(!has_ctx_action(KeyAction::ToggleVisual));
    assert!(!has_ctx_action(KeyAction::ThreeWayInspector));
    assert!(!has_ctx_action(KeyAction::SwitchDiffSide));
    assert!(has_ctx_action(KeyAction::NextHunk));
    assert!(has_ctx_action(KeyAction::CycleDiffContext));

    // 2. CommitMessageEditor with editing_author = true shows Enter/Esc Apply instead of Esc Back
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    ts.dispatch(Action::CommitFocusAuthorInput);
    let buf = ts.render(160, 40);
    let author_footer = row_text(&buf, 39);
    assert!(author_footer.contains("Enter/Esc"), "{author_footer}");
    assert!(author_footer.contains("Apply"), "{author_footer}");
    assert!(!author_footer.contains("Back"), "{author_footer}");

    // 3. LogBranchesTree under JetBrains preset (tree_speed_search = true) hides captured single letters
    let mut jb_ts = TestSession::with_snapshot(snapshot());
    jb_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Jetbrains);
    jb_ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    jb_ts.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    let buf = jb_ts.render(160, 40);
    let jb_footer = row_text(&buf, 39);
    assert!(jb_footer.contains("Type"), "{jb_footer}");
    assert!(jb_footer.contains("Ctrl+F"), "{jb_footer}");
    assert!(jb_footer.contains("Del"), "{jb_footer}");
    assert!(!jb_footer.contains("Checkout"), "{jb_footer}");
    assert!(!jb_footer.contains("Fetch"), "{jb_footer}");
    assert!(!jb_footer.contains("Pull"), "{jb_footer}");

    // 4. ConsoleOutputDetail help does not advertise GitStatusProbe and `p` does not trigger probe
    let mut console_ts = TestSession::with_snapshot(snapshot());
    console_ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    console_ts.dispatch(Action::FocusPane(PaneId::ConsoleOutputDetail));
    let detail_help = build_help_rows(console_ts.state(), "");
    assert!(
        !detail_help.iter().take(5).any(|r| matches!(
            r,
            HelpRow::Entry {
                run: Some(KeyAction::GitStatusProbe),
                ..
            }
        )),
        "ConsoleOutputDetail context help should not advertise GitStatusProbe"
    );
    let _ = console_ts.take_requests();
    console_ts.send_key(KeyCode::Char('p'), KeyModifiers::NONE);
    let reqs = console_ts.take_requests();
    assert!(
        !reqs
            .iter()
            .any(|(r, _)| matches!(r, TaskRequest::RunGitCli { .. })),
        "p in ConsoleOutputDetail must not run RunGitCli: {reqs:?}"
    );
}

#[test]
fn footer_selective_show_hint_and_declaration_order() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));

    // Default Log footer places Log scope before Global scope
    let buf = ts.render(200, 30);
    let default_footer = row_text(&buf, 29);
    let filter_pos = default_footer.find("Filter").expect(&default_footer);
    let menu_pos = default_footer.find("Menu").expect(&default_footer);
    assert!(filter_pos < menu_pos, "{default_footer}");
    assert!(default_footer.contains("Checkout"), "{default_footer}");
    assert!(default_footer.contains("Help"), "{default_footer}");

    // Hide checkout, promote uncommit via prepend_keymap, and hide help
    let ov: KeymapConfigOverlay = toml::from_str(
        r#"
[log]
prepend_keymap = [
    { on = "u", run = "uncommit", show_hint = true },
    { on = "c", run = "checkout", show_hint = false },
]

[global]
prepend_keymap = [
    { on = "?", run = "help", show_hint = false },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&ov);

    let buf = ts.render(200, 30);
    let updated_footer = row_text(&buf, 29);
    assert!(updated_footer.contains("Uncommit"), "{updated_footer}");
    assert!(!updated_footer.contains("Checkout"), "{updated_footer}");
    assert!(!updated_footer.contains("Help"), "{updated_footer}");
    let uncommit_pos = updated_footer.find("Uncommit").expect(&updated_footer);
    let filter_pos2 = updated_footer.find("Filter").expect(&updated_footer);
    assert!(uncommit_pos < filter_pos2, "{updated_footer}");

    // Reordering entries in [log] changes left-to-right order in footer
    let mut ts_reordered = TestSession::with_snapshot(snapshot());
    ts_reordered.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    ts_reordered.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts_reordered.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    let reorder_ov: KeymapConfigOverlay = toml::from_str(
        r#"
[log]
key_bindings = [
    { on = "y", run = "copy_hash", show_hint = true },
    { on = "c", run = "checkout", show_hint = true },
]
"#,
    )
    .unwrap();
    ts_reordered
        .state_mut()
        .config
        .keymap
        .merge_overlay(&reorder_ov);
    let buf = ts_reordered.render(160, 30);
    let reordered_footer = row_text(&buf, 29);
    let copy_pos = reordered_footer.find("Copy hash").expect(&reordered_footer);
    let checkout_pos = reordered_footer.find("Checkout").expect(&reordered_footer);
    assert!(copy_pos < checkout_pos, "{reordered_footer}");
}

#[test]
fn footer_overflow_single_line_multiline_and_hidden() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));

    // 1. Default footer_max_lines = 1 at narrow width (80 cols): shows `+N` and right-aligned `? Help`
    ts.state_mut().config.keymap.footer_max_lines = 1;
    let buf = ts.render(80, 24);
    let row_last = row_text(&buf, 23);
    assert!(row_last.contains("Filter"), "{row_last}");
    assert!(row_last.contains("Help"), "{row_last}");
    assert!(
        row_last.contains(" +"),
        "expected +N overflow badge: {row_last}"
    );
    assert!(!row_last.contains("Pull"), "{row_last}");
    assert!(!row_last.contains("Push"), "{row_last}");

    // 2. Multi-line footer (footer_max_lines = 2) at 60 cols
    ts.state_mut().config.keymap.footer_max_lines = 2;
    let buf = ts.render(60, 24);
    let row_22 = row_text(&buf, 22);
    let row_23 = row_text(&buf, 23);
    assert!(row_22.contains("Changes"), "{row_22}");
    assert!(row_22.contains("Filter"), "{row_22}");
    assert!(
        !row_22.contains("Help"),
        "Help must sit on bottom row: {row_22}"
    );
    assert!(row_23.contains("Help"), "{row_23}");
    assert!(row_22.contains("Checkout"), "{row_22}");
    assert!(row_23.contains("Go to"), "{row_23}");
    assert!(row_23.contains(" +"), "expected +N on 2nd line: {row_23}");

    // 3. Multi-line footer (footer_max_lines = 3) at 60 cols
    ts.state_mut().config.keymap.footer_max_lines = 3;
    let buf = ts.render(60, 24);
    let combined_footer = format!(
        "{}\n{}\n{}",
        row_text(&buf, 21),
        row_text(&buf, 22),
        row_text(&buf, 23)
    );
    assert!(combined_footer.contains("Push"), "{combined_footer}");
    assert!(combined_footer.contains("Help"), "{combined_footer}");
    assert!(
        !combined_footer.contains(" +"),
        "unexpected +N when all fit: {combined_footer}"
    );

    // 4. Hidden footer (footer_max_lines = 0): no key hints on row 23, but notifications still render
    ts.state_mut().config.keymap.footer_max_lines = 0;
    let buf = ts.render(120, 24);
    let hidden_row = row_text(&buf, 23);
    assert!(!hidden_row.contains("Filter"), "{hidden_row}");
    assert!(!hidden_row.contains("Help"), "{hidden_row}");

    ts.state_mut().notification = Some(crate::app::Notification {
        text: "Fetch finished".to_string(),
        is_error: false,
        action: None,
    });
    let buf = ts.render(120, 24);
    let notif_row = row_text(&buf, 23);
    assert!(notif_row.contains("Fetch finished"), "{notif_row}");
}

#[test]
fn footer_cross_scope_shadowing_does_not_leak_hidden_key() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogDetailsDiff));
    ts.state_mut().log.details.diff_preview = true;

    let ov: KeymapConfigOverlay = toml::from_str(
        r#"
[log]
prepend_keymap = [
    { on = "m", run = "choose_parent", show_hint = true },
]

[diff]
prepend_keymap = [
    { on = "m", run = "cycle_diff_dock", show_hint = false },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&ov);

    let buf = ts.render(160, 40);
    let diff_footer = row_text(&buf, 39);
    assert!(!diff_footer.contains("Dock"), "{diff_footer}");
    assert!(
        !diff_footer.contains("Parent"),
        "shadowed log key leaked: {diff_footer}"
    );
}

#[test]
fn footer_console_probe_vim_diff_noop_append_and_which_key_non_overlap() {
    // 1. Default ConsoleCommandList shows `p Status` without `Pull`;
    //    rebinding git_status_probe in [console] shows `z s Status` while Pull stays scoped to Log.
    let mut console_ts = TestSession::with_snapshot(snapshot());
    console_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    console_ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    console_ts.dispatch(Action::FocusPane(PaneId::ConsoleCommandList));
    let buf = console_ts.render(160, 30);
    let default_console_footer = row_text(&buf, 29);
    assert!(
        default_console_footer.contains(" p  Status"),
        "{default_console_footer}"
    );
    assert!(
        !default_console_footer.contains("Pull"),
        "{default_console_footer}"
    );

    let probe_ov: KeymapConfigOverlay = toml::from_str(
        r#"
[console]
key_bindings = [
    { on = ["z", "s"], run = "git_status_probe", show_hint = true },
]
"#,
    )
    .unwrap();
    console_ts
        .state_mut()
        .config
        .keymap
        .merge_overlay(&probe_ov);
    let buf = console_ts.render(160, 30);
    let custom_console_footer = row_text(&buf, 29);
    assert!(
        custom_console_footer.contains(" z s  Status"),
        "{custom_console_footer}"
    );
    assert!(
        !custom_console_footer.contains("Pull"),
        "{custom_console_footer}"
    );

    // 2. Vim CommitDiffPreview shows `s Stage` and `u Unstage` without duplicate `Space Stage`
    let mut vim_ts = TestSession::with_snapshot(snapshot());
    vim_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Vim);
    vim_ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    vim_ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    let buf = vim_ts.render(160, 30);
    let vim_diff_footer = row_text(&buf, 29);
    assert!(vim_diff_footer.contains(" s  Stage"), "{vim_diff_footer}");
    assert!(vim_diff_footer.contains(" u  Unstage"), "{vim_diff_footer}");
    assert_eq!(
        vim_diff_footer.matches("Stage").count(),
        1,
        "{vim_diff_footer}"
    );
    let space_actions = route_terminal_event(
        &Event::Key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE)),
        vim_ts.state(),
    );
    assert!(
        space_actions
            .iter()
            .any(|a| matches!(a, Action::StageDiffStageSelection)),
        "Space in Vim CommitDiffPreview should still stage: {space_actions:?}"
    );

    // 3. Unbinding `B` via noop in [global] under JetBrains preset shows surviving `Ctrl+`  Branches` in footer.
    let mut noop_ts = TestSession::with_snapshot(snapshot());
    noop_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Jetbrains);
    let noop_ov: KeymapConfigOverlay = toml::from_str(
        r#"
[global]
prepend_keymap = [
    { on = "B", run = "noop" },
]
"#,
    )
    .unwrap();
    noop_ts.state_mut().config.keymap.merge_overlay(&noop_ov);
    noop_ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    noop_ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    let buf = noop_ts.render(220, 30);
    let noop_footer = row_text(&buf, 29);
    assert!(noop_footer.contains(" Ctrl+`  Branches"), "{noop_footer}");

    // 4. [log] append_keymap alias preserves `c Checkout` in its original declaration position.
    let mut append_ts = TestSession::with_snapshot(snapshot());
    append_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    append_ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    append_ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    let append_ov: KeymapConfigOverlay = toml::from_str(
        r#"
[log]
append_keymap = [
    { on = "C", run = "checkout" },
]
"#,
    )
    .unwrap();
    append_ts
        .state_mut()
        .config
        .keymap
        .merge_overlay(&append_ov);
    let buf = append_ts.render(200, 30);
    let append_footer = row_text(&buf, 29);
    let diff_pos = append_footer.find("Diff").expect(&append_footer);
    let checkout_pos = append_footer.find(" c  Checkout").expect(&append_footer);
    let goto_pos = append_footer.find("Go to").expect(&append_footer);
    assert!(
        diff_pos < checkout_pos && checkout_pos < goto_pos,
        "{append_footer}"
    );

    // 5. Which-Key popup with custom chord overlay + footer_max_lines = 2 does NOT overwrite either footer row.
    let mut wk_ts = TestSession::with_snapshot(snapshot());
    wk_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    let wk_chord_ov: crate::config::KeymapConfigOverlay = toml::from_str(
        r#"
[log]
key_bindings = [
    { on = [ "g", "g" ], run = "goto_top" },
    { on = [ "g", "r" ], run = "goto_revision" },
]
"#,
    )
    .unwrap();
    wk_ts.state_mut().config.keymap.merge_overlay(&wk_chord_ov);
    wk_ts.state_mut().config.keymap.footer_max_lines = 2;
    wk_ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    wk_ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    wk_ts.send_key(KeyCode::Char('g'), KeyModifiers::NONE);
    let buf = wk_ts.render(80, 24);
    let row_22 = row_text(&buf, 22);
    let row_23 = row_text(&buf, 23);
    assert!(
        row_22.contains("Changes") && row_22.contains("Filter") && row_22.contains("Checkout"),
        "{row_22}"
    );
    assert!(
        row_23.contains("Branches") && row_23.contains("Help"),
        "{row_23}"
    );
    let above_footer = (0..22)
        .map(|y| row_text(&buf, y))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(above_footer.contains("g +"), "{above_footer}");
}

#[test]
fn stash_braces_popup_interior_click_esc_button_and_new_branch_shortcut() {
    // 1. Stash i18n formatting renders single braces `stash@{0}`, never `stash@{{0}}`.
    let zh = crate::i18n::I18n::load("zh-CN", None);
    assert_eq!(
        zh.git_op_label(&GitOp::StashApply {
            index: 0,
            pop: false,
            reinstate_index: false,
        }),
        "应用 stash@{0}"
    );
    let en = crate::i18n::I18n::load("en-US", None);
    assert_eq!(
        en.git_op_label(&GitOp::StashApply {
            index: 2,
            pop: true,
            reinstate_index: false,
        }),
        "Pop stash@{2}"
    );
    assert_eq!(
        zh.git_op_label(&GitOp::StashDrop { index: 1 }),
        "删除 stash@{1}"
    );

    // 2. Clicking inside ShortcutsHelp popup does NOT dismiss it; `[Esc]` or backdrop DOES.
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.send_key(KeyCode::Char('?'), KeyModifiers::NONE);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ShortcutsHelp { .. })
    ));
    let _ = ts.render(120, 40);
    let body_rect = ts.region_of(|t| matches!(t, HitTarget::DialogBody));
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        body_rect.x + 2,
        body_rect.y + 1,
    );
    assert!(
        matches!(
            ts.state().modal_stack.last(),
            Some(ModalLayer::ShortcutsHelp { .. })
        ),
        "clicking inside ShortcutsHelp must not close it"
    );
    let esc_rect = ts.region_of(|t| matches!(t, HitTarget::ModalButton(ModalButton::Cancel)));
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        esc_rect.x + 1,
        esc_rect.y,
    );
    assert!(
        ts.state().modal_stack.is_empty(),
        "clicking [Esc] button should close ShortcutsHelp"
    );

    // 3. BranchesQuickView: `[Esc]` closes, backdrop closes, rebound NewBranch (`F7`) works inside popup.
    let mut bp_ts = TestSession::with_snapshot(snapshot());
    bp_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    let ov: KeymapConfigOverlay = toml::from_str(
        r#"
[branch]
prepend_keymap = [
    { on = [ "n" ], run = "noop" },
    { on = [ "<F7>" ], run = "new_branch", show_hint = true },
]
"#,
    )
    .unwrap();
    bp_ts.state_mut().config.keymap.merge_overlay(&ov);
    bp_ts.send_key(KeyCode::Char('B'), KeyModifiers::SHIFT);
    let buf = bp_ts.render(140, 40);
    let screen = screen_text(&buf);
    assert!(
        screen.contains("F7"),
        "popup should show F7 hint:\n{screen}"
    );

    bp_ts.send_mouse(MouseEventKind::Down(MouseButton::Left), 130, 20);
    assert!(
        bp_ts.state().modal_stack.is_empty(),
        "clicking backdrop outside BranchesQuickView should close it"
    );

    bp_ts.send_key(KeyCode::Char('B'), KeyModifiers::SHIFT);
    bp_ts.send_key(KeyCode::F(7), KeyModifiers::NONE);
    assert!(
        matches!(
            bp_ts.state().modal_stack.last(),
            Some(ModalLayer::Dialog(_))
        ),
        "pressing F7 in BranchesQuickView should open NewBranch dialog: {:?}",
        bp_ts.state().modal_stack
    );

    // 4. Cross-scope shadowing: [branch] binds <F7> to rename_branch while [log] binds <F7> to new_branch.
    let mut shadow_ts = TestSession::with_snapshot(snapshot());
    shadow_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    let shadow_ov: KeymapConfigOverlay = toml::from_str(
        r#"
[branch]
prepend_keymap = [
    { on = [ "<F7>" ], run = "rename_branch" },
]
[log]
prepend_keymap = [
    { on = [ "<F7>" ], run = "new_branch", show_hint = true },
]
"#,
    )
    .unwrap();
    shadow_ts
        .state_mut()
        .config
        .keymap
        .merge_overlay(&shadow_ov);
    shadow_ts.send_key(KeyCode::Char('B'), KeyModifiers::SHIFT);
    let buf = shadow_ts.render(140, 40);
    let shadow_screen = screen_text(&buf);
    let shadow_new_branch_line = shadow_screen
        .lines()
        .find(|l| l.contains("New Branch"))
        .unwrap_or_default();
    assert!(
        shadow_new_branch_line.contains("Ctrl+N"),
        "shadowed F7 should fall back to Ctrl+N:\n{shadow_screen}"
    );
    assert!(
        !shadow_new_branch_line.contains("F7"),
        "shadowed F7 must not be advertised on New Branch:\n{shadow_screen}"
    );
    shadow_ts.send_key(KeyCode::F(7), KeyModifiers::NONE);
    assert!(
        !matches!(
            shadow_ts.state().modal_stack.last(),
            Some(ModalLayer::Dialog(_))
        ),
        "shadowed F7 must not open NewBranch dialog: {:?}",
        shadow_ts.state().modal_stack
    );

    // 5. Unbinding <C-n> via noop in [global] hides Ctrl+N and disables it in BranchesQuickView.
    let mut unbind_ts = TestSession::with_snapshot(snapshot());
    unbind_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    let unbind_ov: KeymapConfigOverlay = toml::from_str(
        r#"
[global]
prepend_keymap = [
    { on = [ "<C-n>" ], run = "noop" },
]
"#,
    )
    .unwrap();
    unbind_ts
        .state_mut()
        .config
        .keymap
        .merge_overlay(&unbind_ov);
    unbind_ts.send_key(KeyCode::Char('B'), KeyModifiers::SHIFT);
    let buf = unbind_ts.render(140, 40);
    let unbind_screen = screen_text(&buf);
    assert!(
        !unbind_screen.contains("Ctrl+N"),
        "unbound Ctrl+N must not be shown:\n{unbind_screen}"
    );
    unbind_ts.send_key(KeyCode::Char('n'), KeyModifiers::CONTROL);
    assert!(
        !matches!(
            unbind_ts.state().modal_stack.last(),
            Some(ModalLayer::Dialog(_))
        ),
        "unbound Ctrl+N must not open NewBranch dialog: {:?}",
        unbind_ts.state().modal_stack
    );

    // 6. Dangerous ChoiceDialog interior clicks do not dismiss it, while clicking Cancel closes it.
    let mut crit_ts = TestSession::with_snapshot(snapshot());
    crit_ts.dispatch(Action::OpenDialog(Box::new(
        crate::dialogs::Dialog::Choice(crate::dialogs::ChoiceDialog::confirm(
            "Force Push",
            vec!["Overwrite remote history?".into()],
            "Force Push",
            "Cancel",
            Vec::new(),
        )),
    )));
    let _ = crit_ts.render(120, 40);
    let crit_body = crit_ts.region_of(|t| matches!(t, HitTarget::DialogBody));
    crit_ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        crit_body.x + 1,
        crit_body.y + 1,
    );
    assert!(
        matches!(
            crit_ts.state().modal_stack.last(),
            Some(ModalLayer::Dialog(_))
        ),
        "clicking inside ChoiceDialog must not close it"
    );
    let crit_cancel = crit_ts.region_of(|t| matches!(t, HitTarget::DialogOption(1)));
    crit_ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        crit_cancel.x + 1,
        crit_cancel.y,
    );
    assert!(
        crit_ts.state().modal_stack.is_empty(),
        "clicking Cancel on ChoiceDialog should close it"
    );
}

#[test]
fn commit_editor_focus_bar_and_changes_tree_enter_diff_hint() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.deliver_engine_event(jbgit_engine::EngineEvent::StageStatusLoaded {
        status: Arc::new(jbgit_core::StageStatusSnapshot {
            unstaged: vec![jbgit_core::StageEntry {
                path: "src/lib.rs".into(),
                old_path: None,
                kind: jbgit_core::FileStatusKind::Modified,
            }],
            ..Default::default()
        }),
        epoch: 1,
    });

    // 1. On a container row (Unstaged group), footer does not show `Enter  Diff`.
    ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));
    ts.dispatch(Action::SelectCommitStageRow(0));
    let buf = ts.render(140, 40);
    let group_footer = row_text(&buf, 39);
    assert!(
        !group_footer.contains("Enter  Diff"),
        "group row must not advertise Enter Diff: {group_footer}"
    );

    // 2. On a file row with diff panel open, footer advertises `Enter  Diff`.
    let file_idx = ts
        .state()
        .stage_workbench
        .rows()
        .iter()
        .position(|r| !r.is_container())
        .expect("file row");
    ts.dispatch(Action::SelectCommitStageRow(file_idx));
    let buf = ts.render(140, 40);
    let file_footer = row_text(&buf, 39);
    assert!(
        file_footer.contains("Enter  Diff"),
        "file row should advertise Enter Diff: {file_footer}"
    );

    // 3. CommitMessageEditor displays focused accent bar `▏` only when focused.
    let ed_rect = ts.region_of(|t| matches!(t, HitTarget::CommitEditorArea));
    let unfocused_cell = &buf[(ed_rect.x, ed_rect.y + 1)];
    assert_ne!(unfocused_cell.symbol(), "▏");

    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    let buf = ts.render(140, 40);
    let focused_cell = &buf[(ed_rect.x, ed_rect.y + 1)];
    assert_eq!(focused_cell.symbol(), "▏");
    assert_eq!(focused_cell.fg, ts.state().theme.border_focused);
}

#[test]
fn command_catalog_keyboard_resolution_is_locale_and_mnemonic_independent_and_routing_is_pure() {
    use crate::keymap::{KeyAction, execute_action};

    let make = |lang: &str| {
        let mut ts = TestSession::with_snapshot(snapshot());
        ts.state_mut().i18n = Arc::new(crate::i18n::I18n::load(lang, None));
        ts
    };

    let mut en = make("en-US");
    let mut zh = make("zh-CN");

    // Log-commit commands resolve identical domain variants regardless of locale.
    let tag_of = |acts: Option<Vec<Action>>| -> Vec<String> {
        acts.unwrap_or_default()
            .into_iter()
            .map(|a| match a {
                Action::UncommitHead => "UncommitHead".into(),
                Action::RunGitOp(op) => format!("GitOp:{:?}", std::mem::discriminant(&op)),
                Action::OpenDialog(d) => format!("Dialog:{:?}", std::mem::discriminant(d.as_ref())),
                Action::PromptDeleteBranch { name } => format!("DeleteBranch:{name}"),
                other => format!("{other:?}"),
            })
            .collect()
    };

    for act in [
        KeyAction::Checkout,
        KeyAction::Uncommit,
        KeyAction::Reword,
        KeyAction::DropCommit,
    ] {
        assert_eq!(
            tag_of(execute_action(&act, en.state())),
            tag_of(execute_action(&act, zh.state())),
            "Log command {act:?} must be identical across en-US and zh-CN"
        );
    }

    // Branch-tree commands resolve identically across locales without scanning menu mnemonics.
    en.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    zh.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    if let Some(feature_row) = en.state().log.branches.rows.iter().position(|r| {
        en.state().log.branches.model.nodes[r.node]
            .ref_name
            .as_deref()
            == Some("feature")
    }) {
        en.dispatch(Action::SelectBranchRow(feature_row));
        zh.dispatch(Action::SelectBranchRow(feature_row));
        for act in [
            KeyAction::Checkout,
            KeyAction::RenameBranch,
            KeyAction::DeleteBranch,
        ] {
            let en_tags = tag_of(execute_action(&act, en.state()));
            let zh_tags = tag_of(execute_action(&act, zh.state()));
            assert!(!en_tags.is_empty(), "Branch command {act:?} should resolve");
            assert_eq!(en_tags, zh_tags);
        }
    }

    // Pure routing: `route_terminal_event` borrows `&AppState` immutably and `ModalStack::pop`
    // automatically cleans up owned FileHistory / ConflictResolver / ThreeWayInspector / HookError.
    let immutable_ref: &crate::app::AppState = en.state();
    let routed = route_terminal_event(
        &Event::Key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE)),
        immutable_ref,
    );
    assert!(matches!(
        routed.as_slice(),
        [Action::OpenPopup {
            kind: PopupKind::ShortcutsHelp,
            ..
        }]
    ));

    en.dispatch(Action::OpenConflictResolver("a.rs".into()));
    assert!(en.state().modal_stack.conflict_merge().is_some());
    en.dispatch(Action::PopModal);
    assert!(en.state().modal_stack.conflict_merge().is_none());
}

#[test]
fn menu_shortcuts_omit_shadowed_and_noop_secondary_bindings() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);

    // Shadow `d` in [diff] with `next_hunk` and unbind `<Del>` in [diff] via `noop`
    // while keeping `<Del>` for DiscardChanges in [commit]:
    // `all_shortcuts_for_action` must NOT leak the shadowed `d`.
    let ov: KeymapConfigOverlay = toml::from_str(
        r#"
[diff]
prepend_keymap = [
    { on = "d", run = "next_hunk" },
    { on = "<Del>", run = "noop" },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&ov);
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    let sc = crate::keymap::catalog::all_shortcuts_for_action(
        ts.state(),
        &[crate::config::KeymapScope::Commit],
        &KeyAction::DiscardChanges,
    );
    assert_eq!(
        sc.as_deref(),
        Some("Del"),
        "shadowed 'd' must not appear in multi-key menu hint"
    );

    // When `compare_or_diff` is shadowed in [log] by another action, `log_change_menu_items`
    // must NOT advertise the shadowed shortcut via raw `primary_key_for`.
    let log_ov: KeymapConfigOverlay = toml::from_str(
        r#"
[log]
prepend_keymap = [
    { on = "<C-d>", run = "quit" },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&log_ov);
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogChangesTree));
    let oid0 = ts.state().log_commit_at(0).unwrap().oid;
    ts.deliver_engine_event(jbgit_engine::EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: Arc::new(jbgit_core::CommitChangesBundle {
            key: jbgit_core::DetailsKey::single(oid0),
            details: vec![super::make_details(oid0, vec![], "top")],
            changes: vec![jbgit_core::FileChange {
                path: "a.rs".into(),
                old_path: None,
                kind: jbgit_core::FileStatusKind::Modified,
                additions: 1,
                deletions: 0,
                is_binary: false,
                exists_in_workdir: true,
                old_oid: None,
                new_oid: None,
            }],
        }),
        epoch: 1,
    });
    let menu = crate::menus::log_change_menu_items(ts.state());
    let toggle_diff = find_item(&menu, "Toggle Diff Preview");
    assert_ne!(
        toggle_diff.shortcut.as_deref(),
        Some("Ctrl+D"),
        "shadowed Ctrl+D must not appear on log_change_menu_items"
    );
}

#[test]
fn commit_diff_preview_c_focuses_commit_message_editor() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    assert_eq!(ts.state().focused_pane, PaneId::CommitDiffPreview);

    ts.send_key(KeyCode::Char('c'), KeyModifiers::NONE);
    assert_eq!(
        ts.state().focused_pane,
        PaneId::CommitMessageEditor,
        "pressing 'c' in CommitDiffPreview should focus CommitMessageEditor"
    );

    // Once inside CommitMessageEditor, 'c' must type text rather than re-trigger FocusCommitMsg.
    ts.send_key(KeyCode::Char('c'), KeyModifiers::NONE);
    assert_eq!(ts.state().stage_workbench.editor().text(), "c");
}

#[test]
fn annotate_b_resolves_without_shadowing_across_all_presets() {
    use crate::config::KeymapPreset;
    use crate::keymap::{KeyAction, actions::check_scopes, catalog};

    for preset in [
        KeymapPreset::Default,
        KeymapPreset::Jetbrains,
        KeymapPreset::Vim,
    ] {
        let mut cfg = crate::config::AppConfig::load_defaults();
        cfg.keymap = crate::config::KeymapConfig::for_preset(preset.clone());
        let dir = tempfile::tempdir().unwrap();
        let mut ts = TestSession::with_config(dir.path().to_path_buf(), cfg);

        for (tab, pane) in [
            (WorkspaceTab::Log, PaneId::LogChangesTree),
            (WorkspaceTab::Log, PaneId::LogDetailsDiff),
            (WorkspaceTab::Commit, PaneId::CommitChangesTree),
            (WorkspaceTab::Commit, PaneId::CommitDiffPreview),
        ] {
            ts.dispatch(Action::SwitchTab(tab));
            ts.dispatch(Action::FocusPane(pane));
            let key = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE);
            let m = check_scopes(&[key], ts.state());
            assert!(
                matches!(m, crate::keymap::MatchResult::Exact(b) if b.run == KeyAction::Annotate),
                "expected `b` to match KeyAction::Annotate on {preset:?} / {tab:?} / {pane:?}"
            );
            let sc = catalog::shortcut_for_action(
                ts.state(),
                &crate::keymap::actions::scopes_for_context(ts.state()),
                &KeyAction::Annotate,
            );
            assert_eq!(
                sc.as_deref(),
                Some("b"),
                "expected non-shadowed b shortcut display on {preset:?} / {tab:?} / {pane:?}"
            );
        }
    }
}

#[test]
fn resolve_conflicts_c_resolves_without_shadowing_across_all_presets() {
    use crate::config::KeymapPreset;
    use crate::keymap::{KeyAction, actions::check_scopes, catalog};

    for preset in [
        KeymapPreset::Default,
        KeymapPreset::Jetbrains,
        KeymapPreset::Vim,
    ] {
        let mut cfg = crate::config::AppConfig::load_defaults();
        cfg.keymap = crate::config::KeymapConfig::for_preset(preset.clone());
        let dir = tempfile::tempdir().unwrap();
        let mut ts = TestSession::with_config(dir.path().to_path_buf(), cfg);

        for (tab, pane) in [
            (WorkspaceTab::Log, PaneId::LogCommitTable),
            (WorkspaceTab::Log, PaneId::LogBranchesTree),
            (WorkspaceTab::Commit, PaneId::CommitChangesTree),
            (WorkspaceTab::Commit, PaneId::CommitDiffPreview),
            (WorkspaceTab::Stash, PaneId::StashList),
            (WorkspaceTab::Console, PaneId::ConsoleCommandList),
        ] {
            ts.dispatch(Action::SwitchTab(tab));
            ts.dispatch(Action::FocusPane(pane));
            let key = KeyEvent::new(KeyCode::Char('C'), KeyModifiers::SHIFT);
            let m = check_scopes(&[key], ts.state());
            assert!(
                matches!(m, crate::keymap::MatchResult::Exact(b) if b.run == KeyAction::ResolveConflicts),
                "expected `C` to match KeyAction::ResolveConflicts on {preset:?} / {tab:?} / {pane:?}"
            );
            let sc = catalog::shortcut_for_action(
                ts.state(),
                &crate::keymap::actions::scopes_for_context(ts.state()),
                &KeyAction::ResolveConflicts,
            );
            assert_eq!(
                sc.as_deref(),
                Some("C"),
                "expected non-shadowed C shortcut display on {preset:?} / {tab:?} / {pane:?}"
            );
        }
    }
}

#[test]
fn terminal_too_small_guard_matches_min_threshold_and_i18n_text() {
    use crate::views::{MIN_TERMINAL_HEIGHT, MIN_TERMINAL_WIDTH};

    let mut ts = TestSession::with_snapshot(snapshot());
    let expected_en = format!("(min {MIN_TERMINAL_WIDTH}x{MIN_TERMINAL_HEIGHT})");
    let expected_zh = format!("(最小要求{MIN_TERMINAL_WIDTH}x{MIN_TERMINAL_HEIGHT})");

    // Below MIN_TERMINAL_WIDTH x MIN_TERMINAL_HEIGHT renders the too-small guard in en-US and zh-CN.
    for (w, h) in [
        (35, 8),
        (MIN_TERMINAL_WIDTH - 1, MIN_TERMINAL_HEIGHT),
        (MIN_TERMINAL_WIDTH, MIN_TERMINAL_HEIGHT - 1),
    ] {
        ts.state_mut().i18n = Arc::new(crate::i18n::I18n::load("en-US", None));
        let en_buf = ts.render(w, h);
        let en_txt = screen_text(&en_buf);
        assert!(en_txt.contains("Terminal too small"), "{w}x{h}: {en_txt}");
        assert!(en_txt.contains(&expected_en), "{w}x{h}: {en_txt}");

        ts.state_mut().i18n = Arc::new(crate::i18n::I18n::load("zh-CN", None));
        let zh_buf = ts.render(w, h);
        let zh_txt = screen_text(&zh_buf);
        let zh_compact = zh_txt.replace(' ', "");
        assert!(zh_compact.contains("终端窗口过小"), "{w}x{h}: {zh_txt}");
        assert!(zh_compact.contains(&expected_zh), "{w}x{h}: {zh_txt}");
    }

    // At or above MIN_TERMINAL_WIDTH x MIN_TERMINAL_HEIGHT renders the normal UI without the guard.
    ts.state_mut().i18n = Arc::new(crate::i18n::I18n::load("en-US", None));
    for (w, h) in [(MIN_TERMINAL_WIDTH, MIN_TERMINAL_HEIGHT), (50, 16)] {
        let buf = ts.render(w, h);
        let txt = screen_text(&buf);
        assert!(!txt.contains("Terminal too small"), "{w}x{h}: {txt}");
    }
}

#[test]
fn commit_message_editor_shows_prominent_edit_mode_and_esc_exit_indicators() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));

    // Unfocused: ruler row must not display EDIT badge.
    let buf_unfocused = ts.render(140, 40);
    let ed_rect = ts.region_of(|t| matches!(t, HitTarget::CommitEditorArea));
    let ruler_unfocused = row_text(&buf_unfocused, ed_rect.y);
    assert!(!ruler_unfocused.contains("EDIT"), "{ruler_unfocused}");

    // Focused in en-US: ruler shows EDIT badge; footer leads with emphasized Esc Exit edit pill.
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    let buf_en = ts.render(140, 40);
    let ruler_en = row_text(&buf_en, ed_rect.y);
    assert!(ruler_en.contains("EDIT"), "{ruler_en}");

    let footer_en = row_text(&buf_en, 39);
    assert!(footer_en.contains("Esc"), "{footer_en}");
    assert!(footer_en.contains("Exit edit"), "{footer_en}");

    // Verify Esc key badge cell uses border_focused background and fg_bright foreground.
    let esc_col = footer_en.find(" Esc ").expect(&footer_en) as u16;
    let esc_cell = &buf_en[(esc_col + 1, 39)];
    assert_eq!(esc_cell.bg, ts.state().theme.border_focused);
    assert_eq!(esc_cell.fg, ts.state().theme.fg_bright);

    // Focused in zh-CN: ruler shows 编辑中 and footer shows 退出编辑.
    ts.state_mut().i18n = Arc::new(crate::i18n::I18n::load("zh-CN", None));
    let buf_zh = ts.render(140, 40);
    let ruler_zh = row_text(&buf_zh, ed_rect.y);
    assert!(ruler_zh.replace(' ', "").contains("编辑中"), "{ruler_zh}");
    let footer_zh = row_text(&buf_zh, 39);
    assert!(footer_zh.contains("Esc"), "{footer_zh}");
    assert!(
        footer_zh.replace(' ', "").contains("退出编辑"),
        "{footer_zh}"
    );
}

#[test]
fn unbinding_consolidated_keymap_actions_has_no_ghost_fallbacks() {
    // 1. Unbinding F8, F12, <C-b>, <Del>, <C-e> via noop leaves no ghost fallback firing.
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    let ov: KeymapConfigOverlay = toml::from_str(
        r#"
[global]
prepend_keymap = [
    { on = [ "<F8>" ], run = "noop" },
    { on = [ "<F12>" ], run = "noop" },
    { on = [ "?" ], run = "noop" },
    { on = [ "<F1>" ], run = "help", show_hint = true },
]
[log]
prepend_keymap = [
    { on = [ "<C-b>" ], run = "noop" },
]
[commit]
prepend_keymap = [
    { on = [ "<Del>" ], run = "noop" },
    { on = [ "<C-e>" ], run = "noop" },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&ov);

    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE)),
            ts.state()
        )
        .is_empty()
    );
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE)),
            ts.state()
        )
        .is_empty()
    );

    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL)),
            ts.state()
        )
        .is_empty()
    );

    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE)),
            ts.state()
        )
        .is_empty()
    );

    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL)),
            ts.state()
        )
        .is_empty()
    );

    // 2. Rebound help key (`F1`) opens and closes ShortcutsHelp when query is empty, while `?` no longer closes it.
    ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));
    ts.send_key(KeyCode::F(1), KeyModifiers::NONE);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ShortcutsHelp { .. })
    ));
    ts.send_key(KeyCode::Char('?'), KeyModifiers::SHIFT);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ShortcutsHelp { query, .. }) if query == "?"
    ));
    ts.send_key(KeyCode::Backspace, KeyModifiers::NONE);
    ts.send_key(KeyCode::F(1), KeyModifiers::NONE);
    assert!(ts.state().modal_stack.is_empty());

    // 3. Default preset does not bind `s` in CommitChangesTree or `+`/`-` to staging
    //    (`+`/`-` resize the vertical splitter instead, `u` routes to UndoLastCommit),
    //    while Vim preset still routes s/u in CommitDiffPreview.
    let mut def_ts = TestSession::with_snapshot(snapshot());
    def_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    def_ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    def_ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE)),
            def_ts.state()
        )
        .is_empty(),
        "'s' should not fire in Default CommitChangesTree"
    );
    for code in [KeyCode::Char('+'), KeyCode::Char('-')] {
        let acts = route_terminal_event(
            &Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
            def_ts.state(),
        );
        assert!(
            matches!(acts.as_slice(), [Action::AdjustSplitter { .. }]),
            "{code:?} should adjust splitter rather than stage in CommitChangesTree: {acts:?}"
        );
    }
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE)),
            def_ts.state()
        )
        .as_slice(),
        [Action::UndoLastCommit]
    ));
    def_ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    for code in [KeyCode::Char('+'), KeyCode::Char('-')] {
        let acts = route_terminal_event(
            &Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
            def_ts.state(),
        );
        assert!(
            matches!(acts.as_slice(), [Action::AdjustSplitter { .. }]),
            "{code:?} should adjust splitter rather than stage in CommitDiffPreview: {acts:?}"
        );
    }
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE)),
            def_ts.state()
        )
        .as_slice(),
        [Action::DiffToggleSideBySide(crate::app::DiffScope::Stage)]
    ));
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE)),
            def_ts.state()
        )
        .as_slice(),
        [Action::StageDiffUndoRollback]
    ));

    let mut vim_ts = TestSession::with_snapshot(snapshot());
    vim_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Vim);
    vim_ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    vim_ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE)),
            vim_ts.state()
        )
        .as_slice(),
        [Action::StageDiffStageSelection]
    ));
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE)),
            vim_ts.state()
        )
        .as_slice(),
        [Action::StageDiffUnstageSelection]
    ));

    // 4. `e`/`c` in LogChangesTree and StashDiffPreview route through dynamic keymap
    //    (and uppercase `E` has no local binding).
    def_ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    def_ts.dispatch(Action::FocusPane(PaneId::LogChangesTree));
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE)),
            def_ts.state()
        )
        .as_slice(),
        [Action::ChangesExpandAll(crate::app::ChangesHost::Log, true)]
    ));
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE)),
            def_ts.state()
        )
        .as_slice(),
        [Action::ChangesExpandAll(
            crate::app::ChangesHost::Log,
            false
        )]
    ));
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('E'), KeyModifiers::SHIFT)),
            def_ts.state()
        )
        .is_empty()
    );

    def_ts.dispatch(Action::SwitchTab(WorkspaceTab::Stash));
    def_ts.dispatch(Action::FocusPane(PaneId::StashDiffPreview));
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE)),
            def_ts.state()
        )
        .as_slice(),
        [Action::ChangesExpandAll(
            crate::app::ChangesHost::Stash,
            true
        )]
    ));
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE)),
            def_ts.state()
        )
        .as_slice(),
        [Action::ChangesExpandAll(
            crate::app::ChangesHost::Stash,
            false
        )]
    ));
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('E'), KeyModifiers::SHIFT)),
            def_ts.state()
        )
        .is_empty()
    );
}

#[test]
fn shortcuts_help_close_and_undo_rollback_toast_respect_scope_shadowing() {
    use crate::config::KeymapScope;
    use jbgit_core::{DiffContext, StageLineTracker};

    // 1. `route_shortcuts_help_key` uses `check_scopes`:
    //    - Non-global `help` binding (`<F1>` in `[log]`) closes ShortcutsHelp when query is empty.
    //    - Shadowing global `?` in `[diff]` prevents `?` from closing ShortcutsHelp in Diff.
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    let help_ov: KeymapConfigOverlay = toml::from_str(
        r#"
[log]
prepend_keymap = [
    { on = [ "<F1>" ], run = "help" },
]
[diff]
prepend_keymap = [
    { on = [ "?" ], run = "next_hunk" },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&help_ov);

    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    ts.send_key(KeyCode::F(1), KeyModifiers::NONE);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ShortcutsHelp { .. })
    ));
    ts.send_key(KeyCode::F(1), KeyModifiers::NONE);
    assert!(
        ts.state().modal_stack.is_empty(),
        "non-global [log] help key must close ShortcutsHelp when query is empty"
    );

    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    ts.dispatch(Action::OpenPopup {
        kind: PopupKind::ShortcutsHelp,
        initial_query: String::new(),
    });
    ts.send_key(KeyCode::Char('?'), KeyModifiers::SHIFT);
    assert!(
        matches!(
            ts.state().modal_stack.last(),
            Some(ModalLayer::ShortcutsHelp { query, .. }) if query == "?"
        ),
        "shadowed `?` in [diff] must type into ShortcutsHelp search instead of closing it"
    );
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    // 2. `resolve_shadowed_action_shortcut` and rollback toast respect higher-priority scope shadowing:
    //    unbind `undo_rollback` in [diff] and bind it in [commit] to `w` (shadowed by [diff] `cycle_diff_context`).
    let build_diff = || {
        let base = b"line 1\nline 2\n";
        let local = b"line 1\nline 2 edited\n";
        let tracker = StageLineTracker::new(base, base, local);
        let (hunks, is_truncated) =
            tracker.build_interactive_hunks(false, DiffContext::Three, 1000);
        Arc::new(jbgit_engine::ThreeDocStageDiff {
            key: StageDiffKey {
                path: "src/app.rs".into(),
                old_path: None,
                side: StageDiffSide::Unstaged,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            vcs_exists: true,
            staged_exists: true,
            local_exists: true,
            vcs_bytes: base.to_vec(),
            staged_bytes: base.to_vec(),
            local_bytes: local.to_vec(),
            file_mode: 0o100644,
            mode_change: None,
            is_symlink: false,
            is_binary: false,
            binary: None,
            is_conflicted: false,
            submodule: None,
            lfs: None,
            tracker,
            hunks,
            is_truncated,
            is_too_large: false,
        })
    };

    let mut rb_ts = TestSession::with_snapshot(snapshot());
    rb_ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    let shadowed_only_ov: KeymapConfigOverlay = toml::from_str(
        r#"
[diff]
prepend_keymap = [
    { on = [ "u" ], run = "noop" },
    { on = [ "<C-z>" ], run = "noop" },
]
[commit]
prepend_keymap = [
    { on = [ "w" ], run = "undo_rollback" },
]
"#,
    )
    .unwrap();
    rb_ts
        .state_mut()
        .config
        .keymap
        .merge_overlay(&shadowed_only_ov);
    rb_ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    rb_ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));

    let scopes = [KeymapScope::Diff, KeymapScope::Commit, KeymapScope::Global];
    assert_eq!(
        crate::keymap::resolve::resolve_shadowed_action_shortcut(
            rb_ts.state(),
            &scopes,
            &KeyAction::UndoRollback,
        ),
        None,
        "shadowed [commit] undo_rollback key `w` must not be returned"
    );

    rb_ts
        .state_mut()
        .stage_workbench
        .set_diff_for_test(Some(build_diff()));
    rb_ts.dispatch(Action::StageDiffRollbackSelection);
    rb_ts.complete_rollback();
    let no_key_notice = rb_ts.state().status_notice.clone().unwrap_or_default();
    assert!(
        !no_key_notice.contains(" w ") && !no_key_notice.contains("(w)"),
        "rollback toast must fall back to no-key wording instead of shadowed `w`: {no_key_notice:?}"
    );

    let with_fallback_ov: KeymapConfigOverlay = toml::from_str(
        r#"
[commit]
append_keymap = [
    { on = [ "U" ], run = "undo_rollback" },
]
"#,
    )
    .unwrap();
    rb_ts
        .state_mut()
        .config
        .keymap
        .merge_overlay(&with_fallback_ov);
    assert_eq!(
        crate::keymap::resolve::resolve_shadowed_action_shortcut(
            rb_ts.state(),
            &scopes,
            &KeyAction::UndoRollback,
        )
        .as_deref(),
        Some("U")
    );
    rb_ts
        .state_mut()
        .stage_workbench
        .set_diff_for_test(Some(build_diff()));
    rb_ts.dispatch(Action::StageDiffRollbackSelection);
    rb_ts.complete_rollback();
    let fallback_notice = rb_ts.state().status_notice.clone().unwrap_or_default();
    assert!(
        fallback_notice.contains('U'),
        "rollback toast must advertise unshadowed alias `U`: {fallback_notice:?}"
    );
}

#[test]
fn streamlined_footer_bar_covers_all_13_panes_without_leaks_or_ghost_menus() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);

    // 1. LogCommitTable: Enter Changes, /, Ctrl+D, c, o, ., B, L, P, ?
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    let log_footer = row_text(&ts.render(180, 40), 39);
    for expected in [
        "Enter  Changes",
        "/  Filter",
        "Ctrl+D  Diff",
        "c  Checkout",
        "o  Go to",
        ".  Menu",
        "B  Branches",
        "L  Pull",
        "P  Push",
        "?  Help",
    ] {
        assert!(
            log_footer.contains(expected),
            "LogCommitTable missing {expected}: {log_footer}"
        );
    }
    assert!(!log_footer.contains("Refresh"), "{log_footer}");

    // 2. LogBranchesTree: Enter Filter, /, c, n, Space, d, ., ? (no Branches/Pull/Push/Go to)
    ts.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    let branch_footer = row_text(&ts.render(180, 40), 39);
    for expected in [
        "Enter  Filter",
        "/  Search",
        "c  Checkout",
        "n  Branch",
        "Space  Star",
        "d  Delete",
        ".  Menu",
        "?  Help",
    ] {
        assert!(
            branch_footer.contains(expected),
            "LogBranchesTree missing {expected}: {branch_footer}"
        );
    }
    for forbidden in ["Branches", "Pull", "Push", "Go to"] {
        assert!(
            !branch_footer.contains(forbidden),
            "LogBranchesTree leaked {forbidden}: {branch_footer}"
        );
    }

    // 3. LogChangesTree: Enter Diff, {/} Commit, h History, b Annotate, y Copy path, Esc Back, . Menu
    ts.dispatch(Action::FocusPane(PaneId::LogChangesTree));
    let empty_footer = row_text(&ts.render(180, 40), 39);
    assert!(!empty_footer.contains("Enter  Diff"), "{empty_footer}");
    let oid0 = ts.state().log_commit_at(0).unwrap().oid;
    ts.deliver_engine_event(jbgit_engine::EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: Arc::new(jbgit_core::CommitChangesBundle {
            key: jbgit_core::DetailsKey::single(oid0),
            details: vec![super::make_details(oid0, vec![], "top")],
            changes: vec![jbgit_core::FileChange {
                path: "a.rs".into(),
                old_path: None,
                kind: jbgit_core::FileStatusKind::Modified,
                additions: 1,
                deletions: 0,
                is_binary: false,
                exists_in_workdir: true,
                old_oid: None,
                new_oid: None,
            }],
        }),
        epoch: 1,
    });
    let changes_footer = row_text(&ts.render(180, 40), 39);
    for expected in [
        "Enter  Diff",
        "{/}  Commit",
        "h  History",
        "b  Annotate",
        "y  Copy path",
        "Esc  Back",
        ".  Menu",
        "?  Help",
    ] {
        assert!(
            changes_footer.contains(expected),
            "LogChangesTree missing {expected}: {changes_footer}"
        );
    }
    for forbidden in ["Checkout", "Go to", "Branches", "Pull", "Push"] {
        assert!(
            !changes_footer.contains(forbidden),
            "LogChangesTree leaked {forbidden}: {changes_footer}"
        );
    }

    // 4. LogDetailsDiff (Details mode): e Full Msg, Ctrl+D Diff, y Copy hash, Esc Back, ? Help (no . Menu)
    ts.dispatch(Action::FocusPane(PaneId::LogDetailsDiff));
    ts.state_mut().log.details.diff_preview = false;
    let details_footer = row_text(&ts.render(180, 40), 39);
    for expected in [
        "e  Full Msg",
        "Ctrl+D  Diff",
        "y  Copy hash",
        "Esc  Back",
        "?  Help",
    ] {
        assert!(
            details_footer.contains(expected),
            "LogDetailsDiff(Details) missing {expected}: {details_footer}"
        );
    }
    for forbidden in [
        "Menu", "Filter", "Checkout", "Go to", "Branches", "Pull", "Push",
    ] {
        assert!(
            !details_footer.contains(forbidden),
            "LogDetailsDiff(Details) leaked {forbidden}: {details_footer}"
        );
    }

    // 5. LogDetailsDiff (Diff preview mode): [/], {/}, /, s, f, Esc Back, . Menu
    ts.state_mut().log.details.diff_preview = true;
    let log_diff_footer = row_text(&ts.render(180, 40), 39);
    for expected in [
        "[/]  Hunk",
        "{/}  File",
        "/  Search",
        "s  Split",
        "f  Zoom",
        "Esc  Back",
        ".  Menu",
        "?  Help",
    ] {
        assert!(
            log_diff_footer.contains(expected),
            "LogDetailsDiff(Diff) missing {expected}: {log_diff_footer}"
        );
    }
    for forbidden in ["Filter", "Checkout", "Go to", "Branches", "Pull", "Push"] {
        assert!(
            !log_diff_footer.contains(forbidden),
            "LogDetailsDiff(Diff) leaked {forbidden}: {log_diff_footer}"
        );
    }

    // 6. ZoomedDiff: [/], {/}, /, s, w Wrap, f/Esc Exit zoom, ? Help
    ts.state_mut().log.details.diff.zoomed = true;
    let zoomed_footer = row_text(&ts.render(180, 40), 39);
    for expected in [
        "[/]  Hunk",
        "{/}  File",
        "/  Search",
        "s  Split",
        "w  Wrap",
        "f/Esc  Exit zoom",
        "?  Help",
    ] {
        assert!(
            zoomed_footer.contains(expected),
            "ZoomedDiff missing {expected}: {zoomed_footer}"
        );
    }
    ts.state_mut().log.details.diff.zoomed = false;

    // 7. CommitChangesTree: Space, c, Ctrl+S, a, d, ., P Push, ? Help
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));
    let commit_footer = row_text(&ts.render(180, 40), 39);
    for expected in [
        "Space  Stage",
        "c  Message",
        "Ctrl+S  Commit",
        "a  Amend",
        "d  Discard",
        ".  Menu",
        "P  Push",
        "?  Help",
    ] {
        assert!(
            commit_footer.contains(expected),
            "CommitChangesTree missing {expected}: {commit_footer}"
        );
    }
    assert!(!commit_footer.contains("Branches"), "{commit_footer}");
    assert!(!commit_footer.contains("Pull"), "{commit_footer}");

    // 8. CommitMessageEditor: Esc Exit edit, Ctrl+S, Ctrl+E (no Alt+A in Default)
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    let editor_footer = row_text(&ts.render(180, 40), 39);
    for expected in ["Esc  Exit edit", "Ctrl+S  Commit", "Ctrl+E  Edit"] {
        assert!(
            editor_footer.contains(expected),
            "CommitMessageEditor missing {expected}: {editor_footer}"
        );
    }
    assert!(!editor_footer.contains("Alt+A"), "{editor_footer}");
    assert!(!editor_footer.contains("Menu"), "{editor_footer}");

    // 9. CommitDiffPreview (writable): Space, v, d, [/], {/}, c, Esc Back, . Menu (no / Search or s Split)
    ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    let commit_diff_footer = row_text(&ts.render(180, 40), 39);
    for expected in [
        "Space  Stage",
        "v  Visual",
        "d  Rollback",
        "[/]  Hunk",
        "{/}  File",
        "c  Message",
        "Esc  Back",
        ".  Menu",
    ] {
        assert!(
            commit_diff_footer.contains(expected),
            "CommitDiffPreview missing {expected}: {commit_diff_footer}"
        );
    }
    for forbidden in ["Search", "Split", "Amend", "Discard", "Push"] {
        assert!(
            !commit_diff_footer.contains(forbidden),
            "CommitDiffPreview leaked {forbidden}: {commit_diff_footer}"
        );
    }

    // 10. StashList: Enter Inspect, a Apply, o Pop, n New, d Drop, . Menu
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Stash));
    ts.dispatch(Action::FocusPane(PaneId::StashList));
    let stash_footer = row_text(&ts.render(180, 40), 39);
    for expected in [
        "Enter  Inspect",
        "a  Apply",
        "o  Pop",
        "n  New",
        "d  Drop",
        ".  Menu",
    ] {
        assert!(
            stash_footer.contains(expected),
            "StashList missing {expected}: {stash_footer}"
        );
    }

    // 11. StashDiffPreview: [/], {/}, /, s, Esc Back, . Menu (no Apply/Pop/Drop)
    ts.dispatch(Action::FocusPane(PaneId::StashDiffPreview));
    let stash_diff_footer = row_text(&ts.render(180, 40), 39);
    for expected in [
        "[/]  Hunk",
        "{/}  File",
        "/  Search",
        "s  Split",
        "Esc  Back",
        ".  Menu",
    ] {
        assert!(
            stash_diff_footer.contains(expected),
            "StashDiffPreview missing {expected}: {stash_diff_footer}"
        );
    }
    for forbidden in ["Apply", "Pop", "Drop", "Branches", "Pull", "Push"] {
        assert!(
            !stash_diff_footer.contains(forbidden),
            "StashDiffPreview leaked {forbidden}: {stash_diff_footer}"
        );
    }

    // 12. ConsoleCommandList: Enter Output, p Status, . Menu, ? Help
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    ts.dispatch(Action::FocusPane(PaneId::ConsoleCommandList));
    let console_list_footer = row_text(&ts.render(180, 40), 39);
    for expected in ["Enter  Output", "p  Status", ".  Menu", "?  Help"] {
        assert!(
            console_list_footer.contains(expected),
            "ConsoleCommandList missing {expected}: {console_list_footer}"
        );
    }

    // 13. ConsoleOutputDetail: Ctrl+D/Ctrl+U Page, g/G Top/End, Esc Back, ? Help (no . Menu)
    ts.dispatch(Action::FocusPane(PaneId::ConsoleOutputDetail));
    let console_detail_footer = row_text(&ts.render(180, 40), 39);
    for expected in [
        "Ctrl+D/Ctrl+U  Page",
        "g/G  Top/End",
        "Esc  Back",
        "?  Help",
    ] {
        assert!(
            console_detail_footer.contains(expected),
            "ConsoleOutputDetail missing {expected}: {console_detail_footer}"
        );
    }
    assert!(
        !console_detail_footer.contains("Menu"),
        "{console_detail_footer}"
    );
}

#[test]
fn uppercase_global_shortcuts_work_unshadowed_across_all_non_editor_panes() {
    use crate::keymap::actions::check_scopes;

    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = KeymapConfig::for_preset(KeymapPreset::Default);
    let uppercase_globals = [
        ('B', KeyAction::ToggleBranchesPopup),
        ('F', KeyAction::GitFetch),
        ('L', KeyAction::GitPull),
        ('P', KeyAction::GitPush),
        ('U', KeyAction::UpdateProject),
        ('R', KeyAction::Refresh),
        ('O', KeyAction::SwitchRepository),
        ('W', KeyAction::Worktrees),
        ('C', KeyAction::ResolveConflicts),
    ];
    let panes = [
        (WorkspaceTab::Log, PaneId::LogBranchesTree, false),
        (WorkspaceTab::Log, PaneId::LogCommitTable, false),
        (WorkspaceTab::Log, PaneId::LogChangesTree, false),
        (WorkspaceTab::Log, PaneId::LogDetailsDiff, false),
        (WorkspaceTab::Log, PaneId::LogDetailsDiff, true),
        (WorkspaceTab::Commit, PaneId::CommitChangesTree, false),
        (WorkspaceTab::Commit, PaneId::CommitDiffPreview, false),
        (WorkspaceTab::Stash, PaneId::StashList, false),
        (WorkspaceTab::Stash, PaneId::StashDiffPreview, false),
        (WorkspaceTab::Console, PaneId::ConsoleCommandList, false),
        (WorkspaceTab::Console, PaneId::ConsoleOutputDetail, false),
    ];

    for (tab, pane, diff_preview) in panes {
        ts.dispatch(Action::SwitchTab(tab));
        ts.dispatch(Action::FocusPane(pane));
        ts.state_mut().log.details.diff_preview = diff_preview;
        for (ch, expected) in &uppercase_globals {
            let key = KeyEvent::new(KeyCode::Char(*ch), KeyModifiers::SHIFT);
            let matched = check_scopes(&[key], ts.state());
            assert!(
                matches!(matched, crate::keymap::MatchResult::Exact(b) if b.run == *expected),
                "uppercase '{ch}' must resolve to {expected:?} in {tab:?}/{pane:?} (diff_preview={diff_preview})"
            );
        }
    }
}

#[test]
fn log_filter_bar_keyboard_navigation_chords_and_empty_context_menu() {
    use crate::log_view::{FilterBarItem, FilterField};
    use crossterm::event::{KeyCode, KeyModifiers};
    use jbgit_core::BranchFilter;

    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    let _ = ts.render(120, 30);

    // `/` focuses filter text; `Tab` walks every focusable item in order.
    ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
    assert!(ts.state().log.filter.editing_text);
    assert_eq!(ts.state().log.filter.bar_focus, Some(FilterBarItem::Text));

    let expected_order = [
        FilterBarItem::Regex,
        FilterBarItem::Case,
        FilterBarItem::Chip(FilterField::Branch),
        FilterBarItem::Chip(FilterField::User),
        FilterBarItem::Chip(FilterField::Date),
        FilterBarItem::Chip(FilterField::Paths),
        FilterBarItem::NoMerges,
        FilterBarItem::Presentation,
    ];
    for expected in expected_order {
        ts.send_key(KeyCode::Tab, KeyModifiers::NONE);
        assert!(!ts.state().log.filter.editing_text);
        assert_eq!(ts.state().log.filter.bar_focus, Some(expected));
    }

    // Footer switches into FilterBarNav hints while a non-text bar item is focused.
    let footer_buf = ts.render(120, 30);
    let footer_line = row_text(&footer_buf, 29);
    assert!(
        footer_line.contains("Tab") && footer_line.contains("Esc"),
        "expected FilterBarNav footer hints, got: {footer_line}"
    );

    // BackTab steps backwards to Regex and Enter toggles it.
    for _ in 0..7 {
        ts.send_key(KeyCode::BackTab, KeyModifiers::SHIFT);
    }
    assert_eq!(ts.state().log.filter.bar_focus, Some(FilterBarItem::Regex));
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(ts.state().log.filter.spec.text.regex);

    // Step to Branch chip, press Enter to open popup, Esc closes popup, Del clears active chip.
    ts.send_key(KeyCode::Tab, KeyModifiers::NONE); // Case
    ts.send_key(KeyCode::Tab, KeyModifiers::NONE); // Branch
    assert_eq!(
        ts.state().log.filter.bar_focus,
        Some(FilterBarItem::Chip(FilterField::Branch))
    );
    let _ = ts.render(120, 30);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::FilterEditor {
            field: FilterField::Branch,
            ..
        })
    ));
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(ts.state().modal_stack.is_empty());

    // Apply a branch filter and verify ClearAll appears and Del clears the focused chip.
    ts.state_mut().log.filter.spec.branch = BranchFilter::parse("main");
    let items = ts.state().log.filter.focusable_items(false);
    assert!(items.contains(&FilterBarItem::ClearAll));
    ts.state_mut()
        .log
        .filter
        .set_bar_focus(Some(FilterBarItem::Chip(FilterField::Branch)));
    ts.send_key(KeyCode::Delete, KeyModifiers::NONE);
    assert!(ts.state().log.filter.spec.branch.is_empty());

    // Esc exits FilterBarNav cleanly.
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(ts.state().log.filter.bar_focus, None);

    // Pressing `z` produces no pending chord, while `p` directly opens the Presentation menu.
    ts.send_key(KeyCode::Char('z'), KeyModifiers::NONE);
    assert!(ts.state().pending_keys.is_empty());

    ts.send_key(KeyCode::Char('p'), KeyModifiers::NONE);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ContextMenu { .. })
    ));
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    // Filter actions remain reachable in `?` command palette as well as via `/` + `Tab` and `.` -> `Filter…`.
    let help_filter = crate::keymap::build_help_rows(ts.state(), "filter");
    for expected_action in [
        KeyAction::FilterBranch,
        KeyAction::FilterUser,
        KeyAction::FilterDate,
        KeyAction::FilterPaths,
        KeyAction::ClearLogFilters,
    ] {
        assert!(
            help_filter.iter().any(|row| matches!(
                row,
                crate::keymap::HelpRow::Entry { run: Some(a), .. } if *a == expected_action
            )),
            "expected {expected_action:?} in `?` command palette"
        );
    }

    // `.` on LogCommitTable exposes `Filter…` even when filtered commits are empty.
    ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
    let has_filter = matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ContextMenu { items, .. })
            if items.iter().any(|item| matches!(item.kind, crate::app::ContextMenuEntryKind::Submenu(_)) && item.label.contains("Filter"))
    );
    assert!(has_filter, "populated Log menu must expose Filter submenu");
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    // Filter commits to 0 rows and verify `.` still opens a fallback menu with Filter…
    ts.state_mut().log.graph.cached = None;
    ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
    let empty_has_menu = matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ContextMenu { items, .. }) if !items.is_empty()
    );
    assert!(
        empty_has_menu,
        "empty LogCommitTable must still open a context menu on `.`"
    );
}

#[test]
fn commit_options_and_undo_last_commit_are_keyboard_reachable() {
    use crossterm::event::{KeyCode, KeyModifiers};
    use jbgit_core::{RequestSlotId, StageStatusSnapshot};
    use jbgit_engine::{CommitPrecheckInfo, EngineEvent, TaskRequest};
    use std::sync::Arc;

    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));
    let _ = ts.render(120, 30);

    // Hooks / AllowEmpty / Author / Signoff are reachable via `?` command palette and `.` Commit Options menu.
    let pre_ep = ts
        .state()
        .request_slots
        .latest(RequestSlotId::CommitPrecheck)
        .max(1);
    ts.deliver_engine_event(EngineEvent::CommitPrecheckLoaded {
        info: CommitPrecheckInfo {
            has_commit_hooks: true,
            ..Default::default()
        },
        epoch: pre_ep,
    });
    assert!(ts.state().stage_workbench.precheck().has_commit_hooks);
    let help_rows = crate::keymap::build_help_rows(ts.state(), "");
    for expected_action in [
        KeyAction::ToggleSignoff,
        KeyAction::ToggleHooks,
        KeyAction::ToggleAllowEmpty,
        KeyAction::ToggleAuthor,
        KeyAction::StashAllChanges,
        KeyAction::ApplyPatchClipboard,
    ] {
        assert!(
            help_rows.iter().any(|r| matches!(
                r,
                crate::keymap::HelpRow::Entry { run: Some(a), .. } if *a == expected_action
            )),
            "expected {expected_action:?} in `?` command palette"
        );
    }

    let initial_hooks = ts.state().stage_workbench.run_hooks();
    ts.dispatch_many(
        crate::keymap::catalog::execute_action(&KeyAction::ToggleHooks, ts.state()).unwrap(),
    );
    assert_eq!(ts.state().stage_workbench.run_hooks(), !initial_hooks);

    let initial_empty = ts.state().stage_workbench.allow_empty();
    ts.dispatch_many(
        crate::keymap::catalog::execute_action(&KeyAction::ToggleAllowEmpty, ts.state()).unwrap(),
    );
    assert_eq!(ts.state().stage_workbench.allow_empty(), !initial_empty);

    ts.dispatch_many(
        crate::keymap::catalog::execute_action(&KeyAction::ToggleAuthor, ts.state()).unwrap(),
    );
    assert!(ts.state().stage_workbench.show_author_input());
    assert_eq!(ts.state().focused_pane, PaneId::CommitMessageEditor);
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(!ts.state().stage_workbench.editing_author());

    // Ctrl+R opens CommitHistory in CommitMessageEditor.
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    ts.send_key(KeyCode::Char('r'), KeyModifiers::CONTROL);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::CommitHistory { .. })
    ));
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    // Populate CommitChangesTree and verify `.` exposes `Commit Options…`.
    let stage_ep = ts
        .state()
        .request_slots
        .latest(RequestSlotId::StageStatus)
        .max(1);
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot {
            staged: vec![jbgit_core::StageEntry {
                path: "a.rs".into(),
                old_path: None,
                kind: jbgit_core::FileStatusKind::Modified,
            }],
            ..Default::default()
        }),
        epoch: stage_ep,
    });
    ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));
    ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
    let has_options = matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ContextMenu { items, .. })
            if items.iter().any(|item| matches!(item.kind, crate::app::ContextMenuEntryKind::Submenu(_)) && item.label.contains("Commit Options"))
    );
    assert!(has_options, "stage menu must expose Commit Options submenu");
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    // Clear CommitChangesTree and verify `.` still opens Commit Options / Undo fallback menu.
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot::default()),
        epoch: stage_ep + 1,
    });
    ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
    let empty_has_menu = matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ContextMenu { items, .. }) if !items.is_empty()
    );
    assert!(
        empty_has_menu,
        "empty CommitChangesTree must open Commit Options / Undo menu on `.`"
    );
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    // `u` in CommitChangesTree invokes UndoLastCommit.
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Char('u'), KeyModifiers::NONE);
    let triggered_task_u = ts
        .take_requests()
        .iter()
        .any(|(r, _)| matches!(r, TaskRequest::UndoLastCommit));
    let opened_dialog_u = matches!(ts.state().modal_stack.last(), Some(ModalLayer::Dialog(_)));
    assert!(
        triggered_task_u || opened_dialog_u,
        "`u` in CommitChangesTree must trigger TaskRequest::UndoLastCommit or safety confirmation dialog"
    );
    if opened_dialog_u {
        ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    }
}

#[test]
fn tree_multi_select_works_via_keyboard_in_commit_and_branches_across_presets() {
    use crate::config::{KeymapConfig, KeymapPreset};
    use crossterm::event::{KeyCode, KeyModifiers};
    use jbgit_core::{FileStatusKind, StageEntry, StageStatusSnapshot};
    use jbgit_engine::EngineEvent;
    use std::sync::Arc;

    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot {
            staged: vec![
                StageEntry {
                    path: "one.rs".into(),
                    old_path: None,
                    kind: FileStatusKind::Modified,
                },
                StageEntry {
                    path: "two.rs".into(),
                    old_path: None,
                    kind: FileStatusKind::Modified,
                },
                StageEntry {
                    path: "three.rs".into(),
                    old_path: None,
                    kind: FileStatusKind::Modified,
                },
            ],
            ..Default::default()
        }),
        epoch: 1,
    });
    let _ = ts.render(120, 30);

    // Move onto first file row (`one.rs`), toggle with `m`, extend with `Shift+Down`, clear with `Esc`.
    ts.send_key(KeyCode::Down, KeyModifiers::NONE);
    ts.send_key(KeyCode::Char('m'), KeyModifiers::NONE);
    assert_eq!(ts.state().stage_workbench.multi_selected().len(), 1);
    ts.send_key(KeyCode::Down, KeyModifiers::SHIFT);
    assert!(ts.state().stage_workbench.multi_selected().len() >= 2);
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(ts.state().stage_workbench.multi_selected().is_empty());

    // LogBranchesTree: Insert + Shift+Down + Esc work in both Default and Jetbrains (`tree_speed_search = true`) presets.
    for preset in [KeymapPreset::Default, KeymapPreset::Jetbrains] {
        ts.state_mut().config.keymap = KeymapConfig::for_preset(preset.clone());
        ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
        ts.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
        let _ = ts.render(120, 30);

        ts.send_key(KeyCode::Insert, KeyModifiers::NONE);
        assert_eq!(
            ts.state().log.branches.multi.len(),
            1,
            "Insert must toggle branch multi-select under {preset:?}"
        );
        ts.send_key(KeyCode::Down, KeyModifiers::SHIFT);
        assert!(
            ts.state().log.branches.multi.len() >= 2,
            "Shift+Down must extend branch multi-select under {preset:?}"
        );
        ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
        assert!(
            ts.state().log.branches.multi.is_empty(),
            "Esc must clear branch multi-select under {preset:?}"
        );
    }
}

#[test]
fn splitters_resize_and_reset_via_keyboard_in_views_and_modals() {
    use crossterm::event::{KeyCode, KeyModifiers};
    use jbgit_core::SplitterId;

    let mut ts = TestSession::with_snapshot(snapshot());

    // Log main horizontal splitter (`LogCommitTable` -> `LogRightHorizontal`) via `>` / `<` / `=`
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    let _ = ts.render(120, 30);
    let initial_log_ratio = ts.state().splitters.ratio(SplitterId::LogRightHorizontal);
    ts.send_key(KeyCode::Char('>'), KeyModifiers::NONE);
    let widened_log_ratio = ts.state().splitters.ratio(SplitterId::LogRightHorizontal);
    assert!(widened_log_ratio > initial_log_ratio);
    ts.send_key(KeyCode::Char('='), KeyModifiers::NONE);
    let reset_log_ratio = ts.state().splitters.ratio(SplitterId::LogRightHorizontal);
    assert!((reset_log_ratio - initial_log_ratio).abs() < 0.01);

    // Commit main horizontal splitter
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));
    let _ = ts.render(120, 30);
    let initial_commit_ratio = ts.state().splitters.ratio(SplitterId::CommitMainHorizontal);
    ts.send_key(KeyCode::Char('<'), KeyModifiers::NONE);
    let narrowed_commit_ratio = ts.state().splitters.ratio(SplitterId::CommitMainHorizontal);
    assert!(narrowed_commit_ratio < initial_commit_ratio);
    ts.send_key(KeyCode::Char('='), KeyModifiers::NONE);
    let reset_commit_ratio = ts.state().splitters.ratio(SplitterId::CommitMainHorizontal);
    assert!((reset_commit_ratio - initial_commit_ratio).abs() < 0.01);

    // Reflog modal splitters (`>` / `=`)
    ts.dispatch(Action::OpenReflog("HEAD".into()));
    let _ = ts.render(120, 30);
    assert!(ts.state().modal_stack.reflog().is_some());
    let initial_reflog_h = ts.state().splitters.ratio(SplitterId::ReflogHorizontal);
    ts.send_key(KeyCode::Char('>'), KeyModifiers::NONE);
    assert!(ts.state().splitters.ratio(SplitterId::ReflogHorizontal) > initial_reflog_h);
    ts.send_key(KeyCode::Char('='), KeyModifiers::NONE);
    assert!(
        (ts.state().splitters.ratio(SplitterId::ReflogHorizontal) - initial_reflog_h).abs() < 0.01
    );
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    // File History modal splitters (`<` / `=`)
    ts.dispatch(Action::OpenFileHistory {
        path: "README.md".into(),
        start_oid: None,
        follow_renames: true,
        line_range: None,
    });
    let _ = ts.render(120, 30);
    assert!(ts.state().modal_stack.file_history().is_some());
    let initial_fh_h = ts
        .state()
        .splitters
        .ratio(SplitterId::FileHistoryHorizontal);
    ts.send_key(KeyCode::Char('<'), KeyModifiers::NONE);
    assert!(
        ts.state()
            .splitters
            .ratio(SplitterId::FileHistoryHorizontal)
            < initial_fh_h
    );
    ts.send_key(KeyCode::Char('='), KeyModifiers::NONE);
    assert!(
        (ts.state()
            .splitters
            .ratio(SplitterId::FileHistoryHorizontal)
            - initial_fh_h)
            .abs()
            < 0.01
    );
}

#[test]
fn active_actions_have_i18n_and_valid_presets() {
    use crate::config::{KeymapConfig, KeymapPreset, KeymapScope};
    use crate::i18n::{EMBEDDED_EN_US, EMBEDDED_ZH_CN};
    use crate::keymap::KeyAction;

    fn get_nested<'a>(root: &'a toml::Value, dot_key: &str) -> Option<&'a str> {
        let mut cur = root;
        for seg in dot_key.split('.') {
            cur = cur.get(seg)?;
        }
        cur.as_str()
    }

    let en: toml::Value = toml::from_str(EMBEDDED_EN_US).expect("valid en-US.toml");
    let zh: toml::Value = toml::from_str(EMBEDDED_ZH_CN).expect("valid zh-CN.toml");

    for action in KeyAction::all_active() {
        let help_key = format!("help.action.{}", action.as_str());
        assert!(
            get_nested(&en, &help_key).is_some(),
            "missing en-US key {help_key}"
        );
        assert!(
            get_nested(&zh, &help_key).is_some(),
            "missing zh-CN key {help_key}"
        );
        if let Some(pill_key) = action.footer_pill_key() {
            assert!(
                get_nested(&en, pill_key).is_some(),
                "missing en-US pill {pill_key}"
            );
            assert!(
                get_nested(&zh, pill_key).is_some(),
                "missing zh-CN pill {pill_key}"
            );
        }
    }

    for preset in [
        KeymapPreset::Default,
        KeymapPreset::Jetbrains,
        KeymapPreset::Vim,
    ] {
        let cfg = KeymapConfig::for_preset(preset.clone());
        for scope in KeymapScope::ALL {
            for b in cfg.bindings_for(scope) {
                assert!(
                    !matches!(b.run, KeyAction::Unknown(_)),
                    "unknown action in {preset:?}/{scope:?}: {:?}",
                    b.run
                );
                if !b.on.is_empty() {
                    assert!(
                        b.parsed_seq().is_some(),
                        "unparseable key {:?} in {preset:?}/{scope:?}",
                        b.on
                    );
                }
            }
        }
    }
}

#[test]
fn review_fixes_keyboard_reachability_and_routing_work_end_to_end() {
    use crate::keymap::{KeyAction, catalog};
    use crossterm::event::{KeyCode, KeyModifiers};
    use jbgit_core::SplitterId;
    use jbgit_engine::EngineEvent;
    use std::sync::Arc;

    let mut ts = TestSession::with_snapshot(snapshot());

    // 1. Typing `-`, `+`, `=`, `<`, `>` in Log filter text box enters text without moving splitters;
    //    `>` / `=` resize & reset once in FilterBarNav or LogCommitTable.
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    let _ = ts.render(120, 30);
    ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
    assert!(ts.state().log.filter.editing_text);
    let before = ts.state().splitters.ratio(SplitterId::LogRightHorizontal);
    ts.type_str("foo-bar=1+2<3>");
    assert_eq!(ts.state().log.filter.spec.text.query, "foo-bar=1+2<3>");
    assert!((ts.state().splitters.ratio(SplitterId::LogRightHorizontal) - before).abs() < 0.01);
    ts.send_key(KeyCode::Tab, KeyModifiers::NONE);
    assert!(!ts.state().log.filter.editing_text);
    assert!(ts.state().log.filter.bar_focus.is_some());
    ts.send_key(KeyCode::Char('>'), KeyModifiers::NONE);
    assert!(ts.state().splitters.ratio(SplitterId::LogRightHorizontal) > before);
    ts.send_key(KeyCode::Char('='), KeyModifiers::NONE);
    assert!((ts.state().splitters.ratio(SplitterId::LogRightHorizontal) - before).abs() < 0.01);
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    // 2. LogBranchesTree: `m` toggles multi-select in Default preset, and Shift+Down extends
    //    multi-select even while branch search mode (`branches.searching`) is active.
    ts.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    ts.send_key(KeyCode::Char('m'), KeyModifiers::NONE);
    assert_eq!(ts.state().log.branches.multi.len(), 1);
    ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
    assert!(ts.state().log.branches.searching);
    ts.send_key(KeyCode::Down, KeyModifiers::SHIFT);
    assert!(ts.state().log.branches.multi.len() >= 2);
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE); // exit search
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE); // clear multi

    // 3. BranchesPopup: `Alt+S` opens the settings context menu.
    ts.send_key(KeyCode::Char('B'), KeyModifiers::SHIFT);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::BranchesPopup { .. })
    ));
    ts.send_key(KeyCode::Char('s'), KeyModifiers::ALT);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ContextMenu { items, .. }) if !items.is_empty()
    ));
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    // 4. Commit view: `f` toggles diff preview collapse, StashAllChanges works via catalog/`.`,
    //    and OngoingContinue / OngoingSkip / OngoingAbort become applicable when rebasing.
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));
    let _ = ts.render(120, 30);
    let was_collapsed = ts.state().stage_workbench.diff_collapsed();
    ts.send_key(KeyCode::Char('f'), KeyModifiers::NONE);
    assert_eq!(ts.state().stage_workbench.diff_collapsed(), !was_collapsed);
    ts.send_key(KeyCode::Char('f'), KeyModifiers::NONE);
    assert_eq!(ts.state().stage_workbench.diff_collapsed(), was_collapsed);

    let _ = ts.take_requests();
    ts.dispatch_many(
        crate::keymap::catalog::execute_action(&KeyAction::StashAllChanges, ts.state()).unwrap(),
    );
    assert!(
        ts.take_requests().iter().any(|(r, _)| {
            matches!(
                r,
                jbgit_engine::TaskRequest::RunGitOp {
                    op: jbgit_core::GitOp::StashPush { .. }
                }
            )
        }),
        "StashAllChanges must dispatch GitOp::StashPush"
    );

    let mut rebase_snap = snapshot();
    rebase_snap.state = jbgit_core::RepositoryState::Rebase {
        progress: Some((1, 2)),
        branch: Some("feat".into()),
    };
    let snap_ep = ts
        .state()
        .request_slots
        .latest(jbgit_core::RequestSlotId::RepoSnapshot)
        .max(1);
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(rebase_snap),
        epoch: snap_ep,
    });
    assert!(catalog::is_action_applicable(
        &KeyAction::OngoingContinue,
        ts.state()
    ));
    assert!(catalog::is_action_applicable(
        &KeyAction::OngoingSkip,
        ts.state()
    ));
    assert!(catalog::is_action_applicable(
        &KeyAction::OngoingAbort,
        ts.state()
    ));

    // Commit `.` menu shows Ongoing submenu when an ongoing operation is active.
    let expected_ongoing = ts
        .state()
        .i18n
        .ongoing_title(jbgit_core::OngoingKind::Rebase)
        .to_string();
    ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
    let has_ongoing_menu = matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ContextMenu { items, .. })
            if items.iter().any(|item| matches!(item.kind, crate::app::ContextMenuEntryKind::Submenu(_))
                && item.label.contains(&expected_ongoing))
    );
    assert!(
        has_ongoing_menu,
        "Commit `.` menu must include ongoing '{expected_ongoing}' submenu"
    );
}

#[test]
fn default_keymap_enforces_three_tier_zero_chord_invariants() {
    use crate::config::{KeymapConfig, KeymapPreset, KeymapScope};
    use crate::keymap::catalog;
    use crossterm::event::KeyCode;

    // 1 & 3. Default and Jetbrains presets have zero multi-key chords and no local uppercase
    // single letters outside the explicit navigation-pair whitelist (`G`, `N`).
    for preset in [KeymapPreset::Default, KeymapPreset::Jetbrains] {
        let cfg = KeymapConfig::for_preset(preset.clone());
        for scope in KeymapScope::ALL {
            for b in cfg.bindings_for(scope) {
                if !b.run.is_active() {
                    continue;
                }
                let seq = b.parsed_seq().unwrap_or_else(|| {
                    panic!("invalid sequence {:?} in {preset:?}/{scope:?}", b.on)
                });
                assert_eq!(
                    seq.strokes.len(),
                    1,
                    "preset {preset:?} scope {scope:?} must not contain multi-key chords: {:?} -> {:?}",
                    b.on,
                    b.run
                );
                let stroke = &seq.strokes[0];
                if KeymapScope::WORKSPACE_SCOPES.contains(&scope)
                    && scope != KeymapScope::Global
                    && !stroke.ctrl
                    && !stroke.alt
                    && let KeyCode::Char(c) = stroke.code
                    && c.is_ascii_uppercase()
                {
                    assert!(
                        matches!(c, 'G' | 'N'),
                        "non-global scope {scope:?} in {preset:?} must not bind uppercase '{c}' (bound to {:?})",
                        b.run
                    );
                }
            }
        }
    }

    // 2. Default [global] single-key unmodified/shift-only uppercase letters are exactly B/F/L/P/U/R/O/W/C.
    let default_cfg = KeymapConfig::for_preset(KeymapPreset::Default);
    let mut global_uppers: Vec<(char, KeyAction)> = default_cfg
        .bindings_for(KeymapScope::Global)
        .iter()
        .filter(|b| b.run.is_active())
        .filter_map(|b| {
            let s = &b.parsed_seq()?.strokes[0];
            if !s.ctrl
                && !s.alt
                && let KeyCode::Char(c) = s.code
                && c.is_ascii_uppercase()
            {
                Some((c, b.run.clone()))
            } else {
                None
            }
        })
        .collect();
    global_uppers.sort_by_key(|(c, _)| *c);
    let mut expected_uppers = vec![
        ('B', KeyAction::ToggleBranchesPopup),
        ('C', KeyAction::ResolveConflicts),
        ('F', KeyAction::GitFetch),
        ('L', KeyAction::GitPull),
        ('O', KeyAction::SwitchRepository),
        ('P', KeyAction::GitPush),
        ('R', KeyAction::Refresh),
        ('U', KeyAction::UpdateProject),
        ('W', KeyAction::Worktrees),
    ];
    expected_uppers.sort_by_key(|(c, _)| *c);
    assert_eq!(global_uppers, expected_uppers);

    // 4. Default uses terminal-safe modifiers across workspace scopes (no Ctrl+Shift, Alt+Shift, Ctrl+Alt,
    //    Ctrl+Enter, Alt+Enter, Ctrl+M, Ctrl+I, Ctrl+`, Ctrl+~, or Alt+letter/Alt+digit).
    for scope in KeymapScope::WORKSPACE_SCOPES {
        for b in default_cfg.bindings_for(scope) {
            if !b.run.is_active() {
                continue;
            }
            let s = &b.parsed_seq().unwrap().strokes[0];
            assert!(
                !(s.ctrl && s.shift),
                "Default {scope:?} must not use Ctrl+Shift: {:?} -> {:?}",
                b.on,
                b.run
            );
            assert!(
                !(s.alt && s.shift),
                "Default {scope:?} must not use Alt+Shift: {:?} -> {:?}",
                b.on,
                b.run
            );
            assert!(
                !(s.ctrl && s.alt),
                "Default {scope:?} must not use Ctrl+Alt: {:?} -> {:?}",
                b.on,
                b.run
            );
            if s.ctrl {
                assert!(
                    !matches!(
                        s.code,
                        KeyCode::Enter | KeyCode::Char('m' | 'M' | 'i' | 'I' | '`' | '~')
                    ),
                    "Default {scope:?} uses terminal-conflicting Ctrl binding {:?} -> {:?}",
                    b.on,
                    b.run
                );
            }
            if s.alt {
                assert!(
                    matches!(s.code, KeyCode::Left | KeyCode::Right),
                    "Default {scope:?} must not use Alt+Enter/letter/digit {:?} -> {:?}",
                    b.on,
                    b.run
                );
            }
        }
    }

    // 5. All unbound Log, Bisect, Global dialog, and Commit option actions remain registered in `?` command palette.
    let adv = catalog::advanced_tool_actions(&default_cfg);
    for action in [
        KeyAction::GitPullDialog,
        KeyAction::GitRebaseDialog,
        KeyAction::ConfigureRemotes,
        KeyAction::BisectGood,
        KeyAction::BisectBad,
        KeyAction::BisectSkip,
        KeyAction::BisectReset,
        KeyAction::ToggleSignoff,
        KeyAction::ToggleHooks,
        KeyAction::ToggleAllowEmpty,
        KeyAction::ToggleAuthor,
        KeyAction::StashAllChanges,
        KeyAction::ApplyPatchClipboard,
        KeyAction::FilterBranch,
        KeyAction::FilterUser,
        KeyAction::FilterDate,
        KeyAction::FilterPaths,
        KeyAction::ClearLogFilters,
        KeyAction::CollapseLinearBranch,
        KeyAction::ExpandLinearBranch,
        KeyAction::CollapseAllLinearBranches,
        KeyAction::ExpandAllLinearBranches,
        KeyAction::ToggleLinearBek,
        KeyAction::ToggleNoMerges,
        KeyAction::ToggleOnlyAffectedChanges,
        KeyAction::ToggleBranchCompareTreeDiff,
    ] {
        assert!(
            adv.contains(&action),
            "{action:?} must stay reachable in catalog::advanced_tool_actions()"
        );
    }
}

#[test]
fn unbound_workspace_command_auto_surfaces_in_advanced_tool_actions() {
    let mut cfg = KeymapConfig::for_preset(KeymapPreset::Default);
    // Initially `git_fetch` (global) and `toggle_amend` (commit) are bound, so they are NOT in advanced tools.
    let base_adv = crate::keymap::catalog::advanced_tool_actions(&cfg);
    assert!(!base_adv.contains(&KeyAction::GitFetch));
    assert!(!base_adv.contains(&KeyAction::ToggleAmend));

    let ov: KeymapConfigOverlay = toml::from_str(
        r#"
[global]
prepend_keymap = [
    { on = "F", run = "noop" },
]

[commit]
prepend_keymap = [
    { on = "a", run = "noop" },
]
"#,
    )
    .expect("valid overlay");
    cfg.merge_overlay(&ov);

    let adv = crate::keymap::catalog::advanced_tool_actions(&cfg);
    assert!(
        adv.contains(&KeyAction::GitFetch),
        "unbound GitFetch must automatically appear in advanced_tool_actions"
    );
    assert!(
        adv.contains(&KeyAction::ToggleAmend),
        "unbound ToggleAmend must automatically appear in advanced_tool_actions"
    );

    // `git_fetch` is also bound in the `[remotes]` modal section, so only an entry tagged
    // with the `Tools & Diagnostics` scope proves the promotion.
    let mut ts = TestSession::with_snapshot(snapshot());
    let advanced_tag = ts.state().i18n.t("help.scope.advanced").to_string();
    let in_advanced = |rows: &[HelpRow], action: &KeyAction| {
        rows.iter().any(|r| {
            matches!(
                r,
                HelpRow::Entry { run: Some(run), scope_tag, .. }
                    if run == action && *scope_tag == advanced_tag
            )
        })
    };
    let base_rows = build_help_rows(ts.state(), "");
    assert!(!in_advanced(&base_rows, &KeyAction::GitFetch));
    assert!(!in_advanced(&base_rows, &KeyAction::ToggleAmend));

    ts.state_mut().config.keymap = cfg;
    let rows = build_help_rows(ts.state(), "");
    assert!(
        in_advanced(&rows, &KeyAction::GitFetch),
        "unbound GitFetch must surface under `?` -> Tools & Diagnostics"
    );
    assert!(
        in_advanced(&rows, &KeyAction::ToggleAmend),
        "unbound ToggleAmend must surface under `?` -> Tools & Diagnostics"
    );
}

#[test]
fn noop_overlay_stops_lookup_instead_of_falling_through_to_lower_scopes() {
    use crate::config::KeymapScope;
    use crate::keymap::MatchResult;
    use crate::keymap::actions::{check_scopes, route_dynamic_key};

    let refresh = KeyEvent::new(KeyCode::Char('R'), KeyModifiers::SHIFT);
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    assert!(
        matches!(check_scopes(&[refresh], ts.state()), MatchResult::Exact(b) if b.run == KeyAction::Refresh),
        "baseline: `R` resolves to [global] refresh inside the Log tab"
    );

    // Workspace path: `[log] R -> noop` must not fall through to `[global] R -> refresh`.
    let ov: KeymapConfigOverlay = toml::from_str(
        r#"
[log]
prepend_keymap = [ { on = "R", run = "noop" } ]

[worktrees]
prepend_keymap = [ { on = "<Esc>", run = "noop" } ]
"#,
    )
    .expect("valid overlay");
    ts.state_mut().config.keymap.merge_overlay(&ov);
    assert!(matches!(
        check_scopes(&[refresh], ts.state()),
        MatchResult::Exact(b) if b.run == KeyAction::Noop
    ));
    assert!(route_dynamic_key(&refresh, ts.state()).is_none());
    // Other tabs keep the `[global]` binding.
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    assert!(matches!(
        check_scopes(&[refresh], ts.state()),
        MatchResult::Exact(b) if b.run == KeyAction::Refresh
    ));

    // Modal path: `[worktrees] <Esc> -> noop` must not fall through to `[modal]` cancel.
    let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    let km = &ts.state().config.keymap;
    assert_eq!(
        km.match_key_in_scopes(&[KeymapScope::Worktrees, KeymapScope::Modal], &esc, |_| {
            true
        }),
        None
    );
    assert!(!km.matches_action_in_scopes(
        &[KeymapScope::Worktrees, KeymapScope::Modal],
        &esc,
        &KeyAction::Cancel
    ));
}

#[test]
fn noop_single_key_still_allows_chords_that_start_with_it() {
    use crate::keymap::MatchResult;
    use crate::keymap::actions::check_scopes;

    let mut cfg = KeymapConfig::for_preset(KeymapPreset::Default);
    let ov: KeymapConfigOverlay = toml::from_str(
        r#"
[log]
prepend_keymap = [
    { on = "g", run = "noop" },
    { on = ["g", "g"], run = "goto_top" },
]
"#,
    )
    .expect("valid overlay");
    cfg.merge_overlay(&ov);
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = cfg;
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));

    let g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE);
    assert!(matches!(
        check_scopes(&[g], ts.state()),
        MatchResult::Prefix
    ));
    assert!(matches!(
        check_scopes(&[g, g], ts.state()),
        MatchResult::Exact(b) if b.run == KeyAction::GotoTop
    ));
}

#[test]
fn jetbrains_and_vim_presets_keep_legacy_default_shortcuts() {
    use crate::keymap::MatchResult;
    use crate::keymap::actions::check_scopes;

    let key = |code: KeyCode, mods: KeyModifiers| KeyEvent::new(code, mods);
    let ctrl_alt = KeyModifiers::CONTROL | KeyModifiers::ALT;

    for preset in [KeymapPreset::Jetbrains, KeymapPreset::Vim] {
        let mut ts = TestSession::with_snapshot(snapshot());
        ts.state_mut().config.keymap = KeymapConfig::for_preset(preset.clone());

        ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
        for (ev, expected) in [
            (key(KeyCode::Char('k'), ctrl_alt), KeyAction::CommitAndPush),
            (key(KeyCode::Char('z'), ctrl_alt), KeyAction::DiscardChanges),
            (
                key(KeyCode::Char('2'), KeyModifiers::ALT),
                KeyAction::TabLog,
            ),
        ] {
            let found = ts
                .state()
                .config
                .keymap
                .bindings_for(crate::config::KeymapScope::Commit)
                .iter()
                .chain(
                    ts.state()
                        .config
                        .keymap
                        .bindings_for(crate::config::KeymapScope::Global),
                )
                .any(|b| {
                    b.run == expected && b.parsed_seq().is_some_and(|s| s.matches_exact(&[ev]))
                });
            assert!(found, "{preset:?} must keep {ev:?} -> {expected:?}");
        }

        ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
        ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
        let z = key(KeyCode::Char('z'), KeyModifiers::NONE);
        let c = key(KeyCode::Char('c'), KeyModifiers::NONE);
        let g = key(KeyCode::Char('g'), KeyModifiers::NONE);
        let r = key(KeyCode::Char('r'), KeyModifiers::NONE);
        if preset == KeymapPreset::Vim {
            // `z c` / `g r` are chords again, so the second key can never fall back to
            // the default single-key `c` (checkout) / `r` (reword) bindings.
            assert!(matches!(
                check_scopes(&[z], ts.state()),
                MatchResult::Prefix
            ));
            assert!(matches!(
                check_scopes(&[z, c], ts.state()),
                MatchResult::Exact(b) if b.run == KeyAction::CollapseLinearBranch
            ));
            assert!(matches!(
                check_scopes(&[g], ts.state()),
                MatchResult::Prefix
            ));
            assert!(matches!(
                check_scopes(&[g, r], ts.state()),
                MatchResult::Exact(b) if b.run == KeyAction::GotoRevision
            ));
            assert!(matches!(
                check_scopes(&[g, g], ts.state()),
                MatchResult::Exact(b) if b.run == KeyAction::GotoTop
            ));
        } else {
            assert!(matches!(check_scopes(&[z], ts.state()), MatchResult::None));
        }
    }
}

#[test]
fn modal_footer_hints_follow_remapped_keys() {
    use crate::app::RenderContext;
    use crate::config::{AppConfig, KeymapScope};
    use crate::theme::{GlyphMode, ThemePalette};

    let mut cfg = AppConfig::load_defaults();
    let ov: KeymapConfigOverlay = toml::from_str(
        r#"
[tree_browser]
prepend_keymap = [ { on = "v", run = "tree_get_version" } ]

[dialog]
prepend_keymap = [ { on = "<F7>", run = "dialog_opt_checkout" } ]
"#,
    )
    .expect("valid overlay");
    cfg.keymap.merge_overlay(&ov);
    let i18n = crate::i18n::I18n::load("en-US", None);
    let theme = ThemePalette::darcula(true);
    let colors = theme.branch_color_manager();
    let mut hits = crate::hit_test::HitTestRegistry::default();
    let mut ctx = RenderContext::minimal(&theme, GlyphMode::Unicode, &colors, &mut hits);
    ctx.i18n = Some(&i18n);
    ctx.config = Some(&cfg);

    let tree_hint = ctx.t_hints(
        "view.tree.hint",
        &ctx.hints(&[KeymapScope::TreeBrowser, KeymapScope::Modal])
            .key("get", KeyAction::TreeGetVersion),
    );
    assert!(tree_hint.contains("v get version"), "{tree_hint}");

    let checkout = ctx.t_fmt(
        "dialog.new_branch.checkout_checkbox",
        &[(
            "key",
            &ctx.keymap()
                .hint_key(&[KeymapScope::Dialog], &KeyAction::DialogOptCheckout),
        )],
    );
    assert_eq!(checkout, "Checkout branch (F7)");
}

#[test]
fn custom_toml_remaps_all_workspace_modal_and_dialog_scopes_without_rust_changes() {
    let mut cfg = KeymapConfig::for_preset(KeymapPreset::Default);
    let ov: KeymapConfigOverlay = toml::from_str(
        r#"
[global]
prepend_keymap = [
    { on = "<C-c>", run = "noop" },
    { on = "<A-q>", run = "force_quit" },
    { on = "<Enter>", run = "noop" },
    { on = "<F7>", run = "confirm" },
    { on = "<Esc>", run = "noop" },
    { on = "<F8>", run = "cancel" },
    { on = "<F9>", run = "resize_pane_left" },
]

[notification]
prepend_keymap = [
    { on = "<A-z>", run = "noop" },
    { on = "<A-x>", run = "noop" },
    { on = "<F10>", run = "notification_activate" },
    { on = "<F11>", run = "notification_dismiss" },
]

[text_input]
prepend_keymap = [
    { on = "<C-u>", run = "noop" },
    { on = "<A-x>", run = "text_clear_line" },
]

[filter_bar]
prepend_keymap = [
    { on = "<A-r>", run = "noop" },
    { on = "<A-g>", run = "filter_toggle_regex" },
]

[modal]
prepend_keymap = [
    { on = "q", run = "noop" },
    { on = "x", run = "modal_close" },
    { on = "<Esc>", run = "noop" },
    { on = "<F8>", run = "cancel" },
]

[worktrees]
prepend_keymap = [
    { on = "n", run = "noop" },
    { on = "z", run = "worktree_new" },
]

[remotes]
prepend_keymap = [
    { on = "a", run = "noop" },
    { on = "z", run = "remote_add" },
]

[file_history]
prepend_keymap = [
    { on = "f", run = "noop" },
    { on = "t", run = "fh_toggle_follow" },
]

[annotate]
prepend_keymap = [
    { on = "C", run = "noop" },
    { on = "K", run = "annotate_cycle_color_mode" },
]

[reflog]
prepend_keymap = [
    { on = "m", run = "noop" },
    { on = "M", run = "reflog_load_more" },
]

[tree_browser]
prepend_keymap = [
    { on = "e", run = "noop" },
    { on = "X", run = "tree_export" },
]

[conflict]
prepend_keymap = [
    { on = "b", run = "noop" },
    { on = "U", run = "conflict_toggle_base" },
]

[dialog]
prepend_keymap = [
    { on = "<A-c>", run = "noop" },
    { on = "<A-o>", run = "dialog_opt_checkout" },
]

[rebase_todo]
prepend_keymap = [
    { on = "f", run = "noop" },
    { on = "Z", run = "rebase_fixup" },
]
"#,
    )
    .expect("valid custom overlay");
    cfg.merge_overlay(&ov);
    for scope in crate::config::KeymapScope::ALL {
        for b in cfg.bindings_for(scope) {
            assert!(
                !matches!(b.run, KeyAction::Unknown(_)),
                "unexpected Unknown action in {scope:?}: {:?}",
                b.run
            );
        }
    }

    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().config.keymap = cfg;
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));

    // 1. `[global]`: force_quit, confirm, cancel.
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            ts.state(),
        )
        .is_empty()
    );
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::ALT)),
            ts.state(),
        )
        .as_slice(),
        [Action::Quit]
    ));
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            ts.state(),
        )
        .is_empty()
    );
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::F(7), KeyModifiers::NONE)),
            ts.state(),
        )
        .as_slice(),
        [Action::FocusPane(PaneId::LogChangesTree)]
    ));
    ts.dispatch(Action::FocusPane(PaneId::LogChangesTree));
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            ts.state(),
        )
        .is_empty()
    );
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE)),
            ts.state(),
        )
        .as_slice(),
        [Action::FocusPane(PaneId::LogCommitTable)]
    ));
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));

    // 2. `[notification]` + dynamic notification header hints.
    ts.state_mut().notification = Some(crate::app::Notification {
        text: "Completed".into(),
        is_error: false,
        action: Some(("Open".into(), vec![Action::RefreshAll])),
    });
    let notif_screen = screen_text(&ts.render(120, 30));
    assert!(notif_screen.contains("F10"), "{notif_screen}");
    assert!(notif_screen.contains("F11"), "{notif_screen}");
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::ALT)),
            ts.state(),
        )
        .is_empty()
    );
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::F(10), KeyModifiers::NONE)),
            ts.state(),
        )
        .as_slice(),
        [Action::NotificationActivate]
    ));
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::F(11), KeyModifiers::NONE)),
            ts.state(),
        )
        .as_slice(),
        [Action::NotificationDismiss]
    ));
    ts.dispatch(Action::NotificationDismiss);

    // 3. `[filter_bar]` + dynamic filter editing hints.
    ts.state_mut().log.filter.editing_text = true;
    let regex_hint = crate::keymap::catalog::filter_editing_hints(ts.state())
        .into_iter()
        .find(|h| h.label == ts.state().i18n.t("view.footer.pill.regex"))
        .expect("regex hint");
    assert_eq!(regex_hint.key, "Alt+G");
    ts.send_key(KeyCode::Char('r'), KeyModifiers::ALT);
    assert!(!ts.state().log.filter.spec.text.regex);
    ts.send_key(KeyCode::Char('g'), KeyModifiers::ALT);
    assert!(ts.state().log.filter.spec.text.regex);
    ts.state_mut().log.filter.editing_text = false;

    // 4. `[worktrees]` + `[modal]`.
    ts.dispatch(Action::OpenWorktrees);
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)),
            ts.state(),
        )
        .is_empty()
    );
    let wt_new = route_terminal_event(
        &Event::Key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE)),
        ts.state(),
    );
    assert!(matches!(wt_new.as_slice(), [Action::OpenDialog(_)]));
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)),
            ts.state(),
        )
        .is_empty()
    );
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)),
            ts.state(),
        )
        .as_slice(),
        [Action::PopModal]
    ));
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE)),
            ts.state(),
        )
        .as_slice(),
        [Action::PopModal]
    ));
    ts.dispatch(Action::PopModal);

    // 5. `[remotes]`.
    ts.dispatch(Action::OpenRemotes);
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)),
            ts.state(),
        )
        .is_empty()
    );
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE)),
            ts.state(),
        )
        .as_slice(),
        [Action::OpenDialog(_)]
    ));
    ts.dispatch(Action::PopModal);

    // 6. `[file_history]` + `[global]` `resize_pane_left`.
    ts.dispatch(Action::OpenFileHistory {
        path: "README.md".into(),
        start_oid: None,
        follow_renames: true,
        line_range: None,
    });
    let _ = ts.render(120, 30);
    let fh_ratio_before = ts
        .state()
        .splitters
        .ratio(jbgit_core::SplitterId::FileHistoryHorizontal);
    ts.send_key(KeyCode::F(9), KeyModifiers::NONE);
    assert!(
        ts.state()
            .splitters
            .ratio(jbgit_core::SplitterId::FileHistoryHorizontal)
            < fh_ratio_before
    );
    ts.send_key(KeyCode::Char('f'), KeyModifiers::NONE);
    assert!(
        ts.state()
            .modal_stack
            .file_history()
            .expect("fh open")
            .key
            .follow_renames
    );
    ts.send_key(KeyCode::Char('t'), KeyModifiers::NONE);
    assert!(
        !ts.state()
            .modal_stack
            .file_history()
            .expect("fh open")
            .key
            .follow_renames
    );
    ts.dispatch(Action::PopModal);

    // 7. `[annotate]`.
    ts.dispatch(Action::OpenAnnotate {
        path: "README.md".into(),
        rev: None,
    });
    let initial_color = ts
        .state()
        .modal_stack
        .annotate()
        .expect("annotate open")
        .color_mode;
    ts.send_key(KeyCode::Char('C'), KeyModifiers::SHIFT);
    assert_eq!(
        ts.state()
            .modal_stack
            .annotate()
            .expect("annotate open")
            .color_mode,
        initial_color
    );
    ts.send_key(KeyCode::Char('K'), KeyModifiers::SHIFT);
    assert_ne!(
        ts.state()
            .modal_stack
            .annotate()
            .expect("annotate open")
            .color_mode,
        initial_color
    );
    ts.dispatch(Action::PopModal);

    // 8. `[reflog]`.
    ts.dispatch(Action::OpenReflog("HEAD".into()));
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE)),
            ts.state(),
        )
        .is_empty()
    );
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('M'), KeyModifiers::SHIFT)),
            ts.state(),
        )
        .as_slice(),
        [Action::ReflogLoadMore]
    ));
    ts.dispatch(Action::PopModal);

    // 9. `[tree_browser]`.
    ts.dispatch(Action::OpenTreeBrowser { oid: oid(10) });
    if let Some(tb) = ts.state_mut().modal_stack.tree_browser_mut() {
        tb.rows = vec![crate::tree_browser::TreeRow {
            entry: jbgit_core::TreeEntry {
                path: "README.md".into(),
                name: "README.md".into(),
                kind: jbgit_core::TreeEntryKind::Blob,
                mode: 0o100644,
                size: Some(4),
                oid: oid(2),
                symlink_target: None,
            },
            depth: 0,
        }];
        tb.selected = 0;
    }
    assert!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE)),
            ts.state(),
        )
        .is_empty()
    );
    assert!(matches!(
        route_terminal_event(
            &Event::Key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT)),
            ts.state(),
        )
        .as_slice(),
        [Action::OpenDialog(_)]
    ));
    ts.dispatch(Action::PopModal);

    // 10. `[conflict]`.
    let doc = jbgit_core::ConflictDocument::from_three_way(
        "conflict.txt",
        "a\n<<<<<<< HEAD\nb\n=======\nc\n>>>>>>> feat\n",
        Some("a\nbase\n"),
        Some("a\nb\n"),
        Some("a\nc\n"),
        Default::default(),
    );
    ts.state_mut()
        .modal_stack
        .push(ModalLayer::ConflictResolver(Box::new(
            crate::app::ConflictMergeState {
                path: "conflict.txt".into(),
                doc: Some(doc),
                ..Default::default()
            },
        )));
    ts.send_key(KeyCode::Char('b'), KeyModifiers::NONE);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ConflictResolver(cm)) if !cm.show_base
    ));
    ts.send_key(KeyCode::Char('U'), KeyModifiers::SHIFT);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ConflictResolver(cm)) if cm.show_base
    ));
    ts.dispatch(Action::PopModal);

    // 11. `[dialog]` + `[text_input]`.
    ts.dispatch(Action::OpenDialog(Box::new(Dialog::NewBranch(
        crate::dialogs::NewBranchDialog::new("New Branch", "Name:", "HEAD", "feat", vec![], false),
    ))));
    ts.send_key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    ts.send_key(KeyCode::Char('c'), KeyModifiers::ALT);
    let Some(ModalLayer::Dialog(d)) = ts.state().modal_stack.last() else {
        panic!("expected NewBranch dialog");
    };
    let Dialog::NewBranch(nb) = d.as_ref() else {
        panic!("expected NewBranch");
    };
    assert_eq!(nb.value, "feat");
    assert!(nb.checkout);

    ts.send_key(KeyCode::Char('x'), KeyModifiers::ALT);
    ts.send_key(KeyCode::Char('o'), KeyModifiers::ALT);
    let Some(ModalLayer::Dialog(d)) = ts.state().modal_stack.last() else {
        panic!("expected NewBranch dialog");
    };
    let Dialog::NewBranch(nb) = d.as_ref() else {
        panic!("expected NewBranch");
    };
    assert!(nb.value.is_empty(), "`Alt+x` must trigger text_clear_line");
    assert!(!nb.checkout, "`Alt+o` must toggle dialog_toggle_checkout");
    ts.dispatch(Action::PopModal);

    // 12. `[rebase_todo]`.
    let dlg = crate::dialogs::RebaseTodoDialog::new(
        Some(oid(9)),
        vec![jbgit_core::TodoEntry::pick(oid(10), "c10")],
        vec!["c10".into()],
    );
    ts.dispatch(Action::OpenDialog(Box::new(Dialog::RebaseTodo(dlg))));
    ts.send_key(KeyCode::Char('f'), KeyModifiers::NONE);
    let Some(ModalLayer::Dialog(d)) = ts.state().modal_stack.last() else {
        panic!("expected RebaseTodo");
    };
    let Dialog::RebaseTodo(rt) = d.as_ref() else {
        panic!("expected RebaseTodo");
    };
    assert_eq!(rt.entries[0].action, jbgit_core::TodoAction::Pick);

    ts.send_key(KeyCode::Char('Z'), KeyModifiers::SHIFT);
    let Some(ModalLayer::Dialog(d)) = ts.state().modal_stack.last() else {
        panic!("expected RebaseTodo");
    };
    let Dialog::RebaseTodo(rt) = d.as_ref() else {
        panic!("expected RebaseTodo");
    };
    assert_eq!(rt.entries[0].action, jbgit_core::TodoAction::Fixup);
}

#[test]
fn locale_hints_never_hardcode_shortcut_key_names() {
    // CS-6.6: shortcut keys shown in hints must come from the active keymap via
    // `{placeholder}`s. Entries listed here mention a key name as plain prose.
    const PROSE_ALLOWLIST: [&str; 2] = [
        "msg_err_empty",      // "Enter a commit message" (verb)
        "search_placeholder", // example query text
    ];
    for (name, src) in [
        ("en-US", include_str!("../i18n/locales/en-US.toml")),
        ("zh-CN", include_str!("../i18n/locales/zh-CN.toml")),
    ] {
        assert_eq!(
            hardcoded_key_hints(src, &PROSE_ALLOWLIST),
            Vec::<String>::new(),
            "{name}"
        );
    }
    // The scanner itself must flag a regression.
    let sample = "[toast]\nfoo = \"Press Esc to close\"\n[view.x]\nhint = \"Ctrl+O open\"\n";
    assert_eq!(hardcoded_key_hints(sample, &[]).len(), 2);
}

/// Locale entries (hints, footers, titles, prompts, toasts) whose text names a
/// literal shortcut key instead of using a keymap `{placeholder}`.
fn hardcoded_key_hints(src: &str, allow: &[&str]) -> Vec<String> {
    const KEY_TOKENS: [&str; 9] = [
        "Ctrl+", "Alt+", "Shift+", "Esc", "Enter", "Tab", "Space", "PgUp", "Del",
    ];
    const HINT_KEYS: [&str; 6] = ["hint", "footer", "title", "prompt", "empty", "cancel"];
    let mut section = "";
    let mut hits = Vec::new();
    for line in src.lines() {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name;
            continue;
        }
        let Some((key, value)) = line.split_once(" = \"") else {
            continue;
        };
        let key = key.trim();
        let is_hint = section == "toast" || HINT_KEYS.iter().any(|k| key.contains(k));
        if !is_hint || allow.contains(&key) {
            continue;
        }
        let names_key = KEY_TOKENS.iter().any(|token| {
            value.match_indices(token).any(|(i, _)| {
                let before = value[..i].chars().next_back();
                let after = value[i + token.len()..].chars().next();
                token.ends_with('+')
                    || (!before.is_some_and(char::is_alphanumeric)
                        && !after.is_some_and(char::is_alphanumeric))
            })
        });
        if names_key {
            hits.push(format!("[{section}] {line}"));
        }
    }
    hits
}

#[test]
fn header_status_notice_truncates_without_hiding_right_buttons_and_styles_errors() {
    use jbgit_core::{GitFailure, GitOpOutcome};
    use jbgit_engine::EngineEvent;

    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().set_error_notice("x".repeat(200));
    let buf = ts.render(100, 24);
    let header_row = row_text(&buf, 0);
    assert!(header_row.contains("✕ "), "{header_row}");
    assert!(header_row.contains('…'), "{header_row}");
    let x_col = (0..100)
        .find(|&x| buf[(x, 0)].symbol() == "✕")
        .expect("error marker on header row");
    assert_eq!(buf[(x_col, 0)].fg, ts.state().theme.status_conflicted);
    assert!(
        ts.hit_center_of(|t| matches!(t, HitTarget::HeaderRefreshButton))
            .is_some(),
        "refresh button must stay visible and clickable"
    );
    assert!(
        ts.hit_center_of(|t| matches!(t, HitTarget::HeaderGlyphButton))
            .is_some(),
        "glyph button must stay visible and clickable"
    );
    assert!(
        ts.hit_center_of(|t| matches!(t, HitTarget::HeaderHelpButton))
            .is_some(),
        "help button must stay visible and clickable"
    );

    // Overwriting status_notice with a normal message clears the error styling.
    ts.state_mut().status_notice = Some("All good".into());
    assert!(!ts.state().is_status_notice_error());
    let buf_ok = ts.render(100, 24);
    let ok_col = (0..100)
        .find(|&x| buf_ok[(x, 0)].symbol() == "A")
        .expect("normal notice start");
    assert_eq!(buf_ok[(ok_col, 0)].fg, ts.state().theme.fg_accent_link);

    // Generic Git failure updates header error notice and keeps footer shortcut hints visible.
    ts.deliver_engine_event(EngineEvent::GitOpFinished(GitOpOutcome::failed(
        GitOp::Fetch,
        GitFailure::Other("network down".into()),
    )));
    assert!(ts.state().is_status_notice_error());
    assert!(
        ts.state()
            .status_notice
            .as_deref()
            .is_some_and(|s| s.contains("network down")),
        "{:?}",
        ts.state().status_notice
    );
    assert!(ts.state().notification.is_none());
}

#[test]
fn palette_hints_reflect_menu_overrides_and_ignore_unbound_keys() {
    let mut ts = TestSession::with_snapshot(snapshot());
    let bindings: KeymapConfigOverlay = toml::from_str(
        r#"
[menu]
prepend_keymap = [
    { on = "<Up>", run = "noop" },
    { on = "<F6>", run = "cursor_up" },
    { on = "<F7>", run = "cursor_down" },
    { on = "<Enter>", run = "noop" },
    { on = "<F10>", run = "confirm" },
    { on = "<Esc>", run = "noop" },
    { on = "<F9>", run = "cancel" },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&bindings);
    ts.send_key(KeyCode::Char('?'), KeyModifiers::SHIFT);
    ts.type_str("tab_");
    let text = screen_text(&ts.render(125, 40));
    assert!(text.contains("F6/F7"), "{text}");
    assert!(text.contains("F10 Run"), "{text}");
    assert!(text.contains("[F9]"), "{text}");
    assert!(!text.contains("[Esc]"), "{text}");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(!ts.state().modal_stack.is_empty());
    ts.send_key(KeyCode::F(7), KeyModifiers::NONE);
    ts.send_key(KeyCode::F(10), KeyModifiers::NONE);
    assert_eq!(ts.state().active_tab, WorkspaceTab::Log);
}

#[test]
fn contextual_footer_menu_dialog_and_filter_follow_topmost_input_scope() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.render(142, 34);
    ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
    ts.send_key(KeyCode::Tab, KeyModifiers::NONE);
    let footer = row_text(&ts.render(142, 34), 33);
    assert!(
        footer.contains("Filter options") && !footer.contains("Next pane"),
        "{footer}"
    );
    assert!(
        footer.contains("Enter  Toggle") && !footer.contains("Clear item"),
        "{footer}"
    );
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    let overlay: KeymapConfigOverlay = toml::from_str(
        r#"
[menu]
prepend_keymap = [{ on = "<Esc>", run = "noop" }, { on = "<F6>", run = "cancel" }]

[text_input]
prepend_keymap = [{ on = "<Esc>", run = "noop" }, { on = "<F7>", run = "text_cancel" }]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&overlay);
    ts.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    ts.render(142, 34);
    ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ContextMenu { .. })
    ));
    let footer = row_text(&ts.render(142, 34), 33);
    assert!(
        footer.contains("F6  Close") && footer.contains("Enter  Choose"),
        "{footer}"
    );
    assert!(
        !footer.contains("Esc") && !footer.contains("Filter") && !footer.contains("Delete"),
        "{footer}"
    );
    ts.send_key(KeyCode::F(6), KeyModifiers::NONE);
    assert!(ts.state().modal_stack.is_empty());

    ts.state_mut().i18n = Arc::new(crate::i18n::I18n::load("zh-CN", None));
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::OpenDialog(Box::new(Dialog::Choice(
        crate::dialogs::ChoiceDialog::confirm(
            "danger",
            vec!["confirm".into()],
            "discard",
            "cancel",
            vec![Action::Quit],
        ),
    ))));
    let footer = row_text(&ts.render(80, 24), 23);
    let text: String = footer.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        text.contains("F7取消") && text.contains("Enter确认所选项"),
        "{footer}"
    );
    assert!(
        !text.contains("Esc") && !text.contains("放弃") && !text.contains("提交"),
        "{footer}"
    );
    ts.send_key(KeyCode::F(7), KeyModifiers::NONE);
    assert!(ts.state().modal_stack.is_empty());
    assert!(!ts.state().should_quit);
}

#[test]
fn compact_footer_retains_confirm_back_and_real_menu_bindings() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.deliver_engine_event(jbgit_engine::EngineEvent::StageStatusLoaded {
        status: Arc::new(jbgit_core::StageStatusSnapshot {
            unstaged: vec![jbgit_core::StageEntry {
                path: "src/lib.rs".into(),
                old_path: None,
                kind: jbgit_core::FileStatusKind::Modified,
            }],
            ..Default::default()
        }),
        epoch: 1,
    });
    let file = ts
        .state()
        .stage_workbench
        .rows()
        .iter()
        .position(|r| !r.is_container())
        .unwrap();
    ts.dispatch(Action::SelectCommitStageRow(file));
    for width in [80, 109, 110, 120] {
        let footer = row_text(&ts.render(width, 24), 23);
        assert!(
            footer.contains("Enter  Diff")
                && footer.contains(".  Menu")
                && footer.trim_end().ends_with("?  Help"),
            "{footer}"
        );
        if footer.contains(" +")
            && let Some(pos) = footer.find("Discard")
        {
            assert!(footer.find("Menu").unwrap() < pos, "{footer}");
        }
    }
    let footer = row_text(&ts.render(200, 24), 23);
    assert!(
        footer.find("d  Discard").unwrap() < footer.find("Enter  Diff").unwrap(),
        "{footer}"
    );

    let ov: KeymapConfigOverlay = toml::from_str(
        r#"
[commit]
prepend_keymap = [
    { on = "<Enter>", run = "noop" },
    { on = "<F6>", run = "confirm" },
    { on = ".", run = "noop" },
]
[diff]
prepend_keymap = [
    { on = "<Esc>", run = "noop" },
    { on = "<F7>", run = "cancel" },
    { on = ".", run = "noop" },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&ov);
    for width in [80, 109, 110, 120] {
        let footer = row_text(&ts.render(width, 24), 23);
        assert!(
            footer.contains("F6  Diff") && footer.contains("Shift+F10  Menu"),
            "{footer}"
        );
        assert!(
            !footer.contains("Enter  Diff") && !footer.contains(".  Menu"),
            "{footer}"
        );
    }
    ts.send_key(KeyCode::F(6), KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::CommitDiffPreview);
    for width in [80, 109, 110, 120] {
        let footer = row_text(&ts.render(width, 24), 23);
        assert!(
            footer.contains("F7  Back") && footer.contains("Shift+F10  Menu"),
            "{footer}"
        );
        assert!(!footer.contains("Esc  Back"), "{footer}");
    }
    ts.send_key(KeyCode::F(10), KeyModifiers::SHIFT);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ContextMenu { .. })
    ));
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    ts.send_key(KeyCode::F(7), KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::CommitChangesTree);
}

#[test]
fn lazy_ref_menu_hints_check_the_selected_row_without_activating_it() {
    use crate::input::menus::{ContextMenuKeyHint, context_menu_key_hint};

    let mut snap = snapshot();
    snap.refs
        .extend((0..4).map(|i| super::local(&format!("attached-{i}"), 12)));
    let mut ts = TestSession::with_snapshot(snap);
    let bindings: KeymapConfigOverlay = toml::from_str(
        r#"
[menu]
prepend_keymap = [
    { on = "<Enter>", run = "noop" },
    { on = "<F6>", run = "confirm" },
    { on = "<C-c>", run = "confirm", show_hint = true },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&bindings);
    ts.render(142, 30);
    ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
    ts.send_key(KeyCode::Char('+'), KeyModifiers::NONE);

    let confirm = KeyEvent::new(KeyCode::F(6), KeyModifiers::NONE);
    let (items, _, depth) = super::top_menu(ts.state());
    assert_eq!(depth, 1);
    assert_eq!(items.len(), 1);
    assert!(items[0].is_submenu());
    for _ in 0..3 {
        let footer = row_text(&ts.render(142, 30), 29);
        assert!(
            footer.contains("F6  Choose") && !footer.contains("Ctrl+C"),
            "{footer}"
        );
        assert_eq!(super::top_menu(ts.state()).2, 1);
    }
    assert_eq!(
        context_menu_key_hint(&confirm, ts.state()),
        Some(ContextMenuKeyHint::Choose)
    );
    assert_eq!(
        context_menu_key_hint(
            &KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ts.state()
        ),
        None
    );
    assert_eq!(
        context_menu_key_hint(
            &KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            ts.state()
        ),
        None
    );

    // A refreshed snapshot may insert refs before the selected row. Hints
    // don't scan to recover the index; explicit activation still validates
    // and finds the same identity, never trusting the old position.
    let snap = Arc::make_mut(ts.state_mut().repo_snapshot.as_mut().unwrap());
    snap.refs.insert(0, super::local("unrelated", 5));
    assert_eq!(context_menu_key_hint(&confirm, ts.state()), None);
    let footer = row_text(&ts.render(142, 30), 29);
    assert!(!footer.contains("Choose"), "{footer}");
    ts.send_key(KeyCode::F(6), KeyModifiers::NONE);
    let (items, _, depth) = super::top_menu(ts.state());
    assert_eq!(depth, 2);
    assert!(find_item(items, "Rename").is_enabled());
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    let snap = Arc::make_mut(ts.state_mut().repo_snapshot.as_mut().unwrap());
    snap.refs.retain(|r| r.name != "attached-3");
    assert_eq!(context_menu_key_hint(&confirm, ts.state()), None);
    assert!(matches!(
        route_terminal_event(&Event::Key(confirm), ts.state()).as_slice(),
        [Action::Notice(reason)] if reason == ts.state().i18n.t("menu.log.ref_changed")
    ));
    assert!(ts.take_git_ops().is_empty());
}

#[test]
fn search_input_footer_hides_workspace_bindings_and_checks_remapped_cancel() {
    let mut ts = TestSession::with_snapshot(snapshot());
    let bindings: KeymapConfigOverlay = toml::from_str(
        r#"
[text_input]
prepend_keymap = [
    { on = "<Esc>", run = "noop" },
    { on = "<F7>", run = "text_cancel" },
]

[global]
prepend_keymap = [
    { on = "<Esc>", run = "noop" },
    { on = "<F6>", run = "cancel" },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&bindings);
    ts.render(142, 34);
    ts.send_key(KeyCode::Char('s'), KeyModifiers::NONE);
    let footer = row_text(&ts.render(142, 34), 33);
    assert!(
        footer.contains("F7  Close search") && footer.contains("Enter  Done"),
        "{footer}"
    );
    assert!(
        !footer.contains("Checkout") && !footer.contains("Esc"),
        "{footer}"
    );
    ts.send_key(KeyCode::Char('c'), KeyModifiers::NONE);
    assert_eq!(ts.state().log.speed_search.query, "c");
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(ts.state().log.speed_search.editing);
    ts.send_key(KeyCode::F(7), KeyModifiers::NONE);
    assert!(!ts.state().log.speed_search.active);

    ts.state_mut().log.details.diff_preview = true;
    ts.dispatch(Action::FocusPane(PaneId::LogDetailsDiff));
    ts.render(142, 34);
    ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
    assert!(ts.state().log.details.diff.search.editing);
    let footer = row_text(&ts.render(142, 34), 33);
    assert!(
        footer.contains("F7  Close search") && footer.contains("Enter  Done"),
        "{footer}"
    );
    assert!(
        !footer.contains("Split") && !footer.contains("Zoom") && !footer.contains("Esc"),
        "{footer}"
    );
    ts.send_key(KeyCode::F(7), KeyModifiers::NONE);
    assert!(!ts.state().log.details.diff.search.active);
}

#[test]
fn zoom_footer_pairs_only_real_exit_keys_and_labels_search_capture() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.state_mut().log.details.diff.zoomed = true;
    let default = row_text(&ts.render(142, 34), 33);
    assert!(default.contains("f/Esc  Exit zoom"), "{default}");

    let no_esc: KeymapConfigOverlay = toml::from_str(
        r#"
[global]
prepend_keymap = [{ on = "<Esc>", run = "noop" }]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&no_esc);
    let footer = row_text(&ts.render(142, 34), 33);
    assert!(
        footer.contains("f  Exit zoom") && !footer.contains("Esc"),
        "{footer}"
    );
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(ts.state().log.details.diff.zoomed);

    let alias: KeymapConfigOverlay = toml::from_str(
        r#"
[global]
append_keymap = [{ on = "<F6>", run = "cancel" }]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&alias);
    let footer = row_text(&ts.render(142, 34), 33);
    assert!(footer.contains("f/F6  Exit zoom"), "{footer}");

    ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
    let typing = row_text(&ts.render(142, 34), 33);
    assert!(
        typing.contains("Esc  Close search")
            && !typing.contains("Exit zoom")
            && !typing.contains("Split"),
        "{typing}"
    );
    ts.send_key(KeyCode::Char('s'), KeyModifiers::NONE);
    assert_eq!(ts.state().log.details.diff.search.query, "s");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        ts.state().log.details.diff.search.active && !ts.state().log.details.diff.search.editing
    );
    let footer = row_text(&ts.render(142, 34), 33);
    assert!(
        footer.contains("F6  Close search") && footer.contains("f  Exit zoom"),
        "{footer}"
    );
    assert!(!footer.contains("f/F6"), "{footer}");
    ts.send_key(KeyCode::F(6), KeyModifiers::NONE);
    assert!(!ts.state().log.details.diff.search.active && ts.state().log.details.diff.zoomed);
    ts.send_key(KeyCode::F(6), KeyModifiers::NONE);
    assert!(!ts.state().log.details.diff.zoomed);
}
