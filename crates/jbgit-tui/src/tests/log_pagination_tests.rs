use super::*;

fn paginated_snapshot(count: u8, loaded_limit: usize, has_more_commits: bool) -> RepoSnapshot {
    let commits: Vec<CommitSummary> = (1..=count)
        .rev()
        .map(|n| CommitSummary {
            oid: oid(n),
            parents: if n > 1 { vec![oid(n - 1)] } else { vec![] },
            author_name: "Alice".into(),
            author_email: "alice@x.io".into(),
            timestamp: 1_700_000_000 + i64::from(n) * 60,
            author_timestamp: 1_700_000_000 + i64::from(n) * 60,
            subject: format!("commit {n:02}"),
            body: String::new(),
        })
        .collect();
    let mut main = local("main", count);
    main.is_head = true;
    RepoSnapshot {
        repo_name: "big-repo".into(),
        head_branch: Some("main".into()),
        head_oid: Some(oid(count)),
        refs: vec![main],
        commits: commits.into(),
        loaded_limit,
        has_more_commits,
        ..Default::default()
    }
}

#[test]
fn scrollbar_width_changes_the_thumb_without_moving_the_log() {
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(paginated_snapshot(250, 250, false));
    ts.render(120, 16);
    let track = ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::Log, _)));
    assert_eq!(track.width, 1);
    for (width, glyph) in [("thin", "│"), ("wide", "█"), ("normal", "┃")] {
        let overlay = toml::from_str(&format!("[layout]\nscrollbar_width = \"{width}\"")).unwrap();
        ts.state_mut().config.jbgit.merge_overlay(&overlay);
        let buf = ts.render(120, 16);
        assert_eq!(
            ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::Log, _))),
            track
        );
        let thumb = &buf[(track.x, track.y)];
        let rail = &buf[(track.x, track.bottom() - 1)];
        assert_eq!(thumb.symbol(), glyph);
        assert_eq!(rail.symbol(), "│");
        assert_ne!(thumb.fg, rail.fg);
    }

    // Verify scrollbar_width applies identically to other views (Console pane) and modal dialogs.
    use crate::dialogs::{Dialog, MessageDialog, MessageIntent};
    use chrono::Local;
    use jbgit_core::{ConsoleLine, ConsoleStream, GitConsoleEntry, WorkspaceTab};
    let wide_overlay = toml::from_str("[layout]\nscrollbar_width = \"wide\"").unwrap();
    ts.state_mut().config.jbgit.merge_overlay(&wide_overlay);
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    ts.state_mut().console.push_started(GitConsoleEntry {
        id: 1,
        started_at: Local::now(),
        duration_ms: Some(12),
        command_line: "git status".into(),
        output_lines: (0..40)
            .map(|i| ConsoleLine {
                stream: ConsoleStream::Stdout,
                text: format!("line {i}"),
            })
            .collect(),
        exit_code: Some(0),
    });
    let console_buf = ts.render(120, 16);
    let console_track = ts.region_of(|t| {
        matches!(
            t,
            HitTarget::Scrollbar(ScrollTarget::Pane(crate::app::ScrollPane::ConsoleOutput), _)
        )
    });
    assert_eq!(
        console_buf[(console_track.x, console_track.y)].symbol(),
        "█"
    );
    assert_eq!(
        console_buf[(console_track.x, console_track.bottom() - 1)].symbol(),
        "│"
    );

    let draft = (0..40)
        .map(|i| format!("row {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    ts.dispatch(Action::OpenDialog(Box::new(Dialog::Message(
        MessageDialog::new("Edit", draft, MessageIntent::RewordHead),
    ))));
    let dialog_buf = ts.render(120, 16);
    let dialog_track =
        ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::Message, _)));
    assert_eq!(dialog_buf[(dialog_track.x, dialog_track.y)].symbol(), "│");
    assert_eq!(
        dialog_buf[(dialog_track.x, dialog_track.bottom() - 1)].symbol(),
        "█"
    );
}

#[test]
fn scrollbar_wheel_moves_the_viewport_before_selection_reaches_the_edge() {
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(paginated_snapshot(250, 250, false));
    let before = ts.render(120, 16);
    let track = ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::Log, _)));
    ts.send_mouse(MouseEventKind::ScrollDown, track.x - 2, track.y);
    let after = ts.render(120, 16);
    assert_eq!(ts.state().log.graph.scroll_offset, 1);
    assert_eq!(ts.state().log.graph.selected_idx, 1);
    // One wheel tick moves the content but is less than half a thumb row.
    assert_eq!(before[(track.x, track.y)], after[(track.x, track.y)]);
    assert!(
        ts.state()
            .hit_registry
            .scrollbar(ScrollTarget::Log)
            .unwrap()
            .top_units
            > 0
    );
    ts.send_mouse(MouseEventKind::ScrollUp, track.x, track.y);
    assert_eq!(ts.state().log.graph.scroll_offset, 0);
}

#[test]
fn scrollbar_drag_preserves_subcell_motion_and_a_single_solid_text_cell() {
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(paginated_snapshot(250, 250, false));
    let before = ts.render(120, 16);
    let track = ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::Log, _)));
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), track.x, track.y);
    ts.send_mouse(
        MouseEventKind::Drag(MouseButton::Left),
        track.x,
        track.y + 1,
    );
    let first = ts.render(120, 16);
    let position = |ts: &TestSession| {
        ts.state()
            .hit_registry
            .scrollbar(ScrollTarget::Log)
            .unwrap()
            .top_units
    };
    let first_top = position(&ts);
    ts.advance_by(Duration::from_millis(16));
    let second = ts.render(120, 16);
    assert!(first_top > 0 && position(&ts) > first_top);
    let top = (track.x, track.y);
    let end = (track.x, track.y + 1);
    assert_eq!(before[top].symbol(), "┃");
    for frame in [&first, &second] {
        assert_eq!(frame[top], before[top]);
        assert_eq!(frame[end], before[end]);
    }
    ts.advance_by(Duration::from_millis(60));
    let settled = ts.render(120, 16);
    assert_eq!(settled[top], before[end]);
    assert_eq!(settled[end], before[top]);
}

#[test]
fn scrollbar_log_releases_at_bottom_after_one_visible_row_of_drag() {
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(paginated_snapshot(36, 36, false));
    ts.dispatch(Action::ScrollListViewport(ScrollTarget::Log, 20));
    let before = ts.render(120, 17);
    let track = ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::Log, _)));
    assert_eq!(track.height, 12);
    let top = track.y + 7;
    let end = (track.x, track.bottom() - 1);
    assert_eq!(before[(track.x, top)].symbol(), "┃");
    assert_eq!(before[end].symbol(), "│");
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), track.x, top);
    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), track.x, top + 1);
    ts.send_mouse(MouseEventKind::Up(MouseButton::Left), track.x, top + 1);
    ts.advance_by(Duration::from_millis(100));
    let after = ts.render(120, 17);
    assert_eq!(ts.state().log.graph.scroll_offset, 24);
    assert_eq!(after[end].symbol(), "┃");
}

#[test]
fn scrollbar_drag_one_cell_keeps_overlapping_log_rows() {
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(paginated_snapshot(250, 250, false));
    ts.render(120, 16);
    let track = ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::Log, _)));
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), track.x, track.y);
    ts.send_mouse(
        MouseEventKind::Drag(MouseButton::Left),
        track.x,
        track.y + 1,
    );
    let buf = ts.render(120, 16);
    let offset = ts.state().log.graph.scroll_offset;
    assert_eq!(buf[(track.x, track.y)].symbol(), "┃");
    assert!(
        (1..usize::from(track.height)).contains(&offset),
        "one cell moved {offset} rows in a {}-row viewport",
        track.height
    );
    ts.advance_by(Duration::from_millis(16));
    assert!(ts.state().log.graph.scroll_offset > offset);
    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), track.x, track.y);
    ts.send_mouse(MouseEventKind::Up(MouseButton::Left), track.x, track.y);
    ts.advance_by(Duration::from_millis(200));
    assert_eq!(ts.state().log.graph.scroll_offset, 0);
    assert!(ts.state().drag_state.is_none());
}

#[test]
fn load_more_virtual_row_renders_clicks_enters_and_wires_command_catalog() {
    let mut ts = TestSession::with_snapshot(paginated_snapshot(5, 5, true));
    ts.state_mut().commit_page_size = 5;
    let buf = ts.render(120, 20);
    let text = screen_text(&buf);
    assert!(
        text.contains("5+ commits"),
        "expected '5+ commits' in Log header, got:\n{text}"
    );
    assert!(
        text.contains("Load More (+5 commits)"),
        "expected virtual Load More row, got:\n{text}"
    );

    // HitTarget::LogLoadMore is registered and clickable.
    let load_more_rect = ts.region_of(|t| matches!(t, HitTarget::LogLoadMore));

    // CommandCatalog applicability & execution.
    assert!(crate::keymap::catalog::is_action_applicable(
        &crate::keymap::KeyAction::LogLoadMore,
        ts.state()
    ));
    let catalog_actions =
        crate::keymap::catalog::execute_action(&crate::keymap::KeyAction::LogLoadMore, ts.state())
            .expect("LogLoadMore produces actions");
    assert!(
        matches!(catalog_actions.as_slice(), [Action::LoadMoreCommits]),
        "unexpected catalog actions: {catalog_actions:?}"
    );

    // Mouse click on virtual tail row dispatches TaskRequest::LoadMoreCommits.
    ts.take_requests();
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        load_more_rect.x + 2,
        load_more_rect.y,
    );
    let recorded = ts.take_requests();
    assert!(
        recorded
            .iter()
            .any(|(req, _)| matches!(req, TaskRequest::LoadMoreCommits)),
        "clicking LogLoadMore must dispatch TaskRequest::LoadMoreCommits; got {recorded:?}"
    );
    assert!(ts.state().loading_more_commits);
    assert!(!crate::keymap::catalog::is_action_applicable(
        &crate::keymap::KeyAction::LogLoadMore,
        ts.state()
    ));

    // While loading, virtual row shows loading label and ignores duplicate clicks.
    let loading_buf = ts.render(120, 20);
    assert!(screen_text(&loading_buf).contains("Loading more commits"));
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        load_more_rect.x + 2,
        load_more_rect.y,
    );
    assert!(
        ts.take_requests().is_empty(),
        "in-flight LoadMoreCommits must ignore duplicate triggers"
    );

    // Deliver the next page (10 commits, still has_more = true) on the current RepoSnapshot epoch.
    let latest_epoch = ts
        .engine
        .latest_epoch(jbgit_core::RequestSlotId::RepoSnapshot);
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(paginated_snapshot(10, 10, true)),
        epoch: latest_epoch,
    });
    assert!(!ts.state().loading_more_commits);
    assert_eq!(ts.state().log.graph.visible_count(), 10);

    // Move cursor to bottom (`G`) onto the virtual Load More row (index 10) and trigger via Enter.
    ts.dispatch(Action::LogEdge { bottom: true });
    assert!(ts.state().log.graph.is_cursor_on_load_more());
    assert!(
        ts.state()
            .log
            .graph
            .selected_oids(ts.state().repo_snapshot.as_ref())
            .is_empty()
    );

    ts.take_requests();
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let recorded_enter = ts.take_requests();
    assert!(
        recorded_enter
            .iter()
            .any(|(req, _)| matches!(req, TaskRequest::LoadMoreCommits)),
        "Enter on virtual Load More row must dispatch LoadMoreCommits; got {recorded_enter:?}"
    );

    // Verify zh-CN rendering of the virtual tail row.
    let mut zh_ts = TestSession::with_snapshot(paginated_snapshot(5, 50_000, true));
    zh_ts.state_mut().i18n = Arc::new(I18n::load("zh-CN", None));
    zh_ts.state_mut().commit_page_size = 50_000;
    let zh_buf = zh_ts.render(120, 20);
    let zh_text = screen_text(&zh_buf);
    let zh_compact: String = zh_text.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        zh_compact.contains("加载更多(+50,000条提交)"),
        "expected zh-CN Load More label, got:\n{zh_text}"
    );
}

#[test]
fn load_more_preserves_scroll_offset_and_selected_oid_losslessly() {
    let mut ts = TestSession::with_snapshot(paginated_snapshot(10, 10, true));
    ts.state_mut().commit_page_size = 10;
    ts.state_mut().log.graph.last_viewport_h = 5;

    // Select row 7 (oid(3)) so scroll_offset advances to 3 (showing rows 3..8).
    ts.dispatch(Action::JumpToLogRow {
        row: 7,
        center: false,
    });
    let selected_before = ts
        .state()
        .log
        .graph
        .selected_oid(ts.state().repo_snapshot.as_ref())
        .expect("selected commit");
    let scroll_before = ts.state().log.graph.scroll_offset;
    assert_eq!(ts.state().log.graph.selected_idx, 7);
    assert_eq!(scroll_before, 3);

    // Trigger LoadMore and deliver 20-commit snapshot whose top 10 commits are identical.
    ts.dispatch(Action::LoadMoreCommits);
    let epoch = ts
        .engine
        .latest_epoch(jbgit_core::RequestSlotId::RepoSnapshot);

    // Build 20-commit snapshot preserving the exact top 10 OIDs (oid(10)..=oid(1))
    // followed by 10 older commits (oid(20)..=oid(11)).
    let mut commits = Vec::new();
    for n in (1..=10u8).rev() {
        let parent = if n > 1 { oid(n - 1) } else { oid(20) };
        commits.push(CommitSummary {
            oid: oid(n),
            parents: vec![parent],
            author_name: "Alice".into(),
            author_email: "alice@x.io".into(),
            timestamp: 1_700_000_000 + i64::from(n + 10) * 60,
            author_timestamp: 1_700_000_000 + i64::from(n + 10) * 60,
            subject: format!("commit {n:02}"),
            body: String::new(),
        });
    }
    for n in (11..=20u8).rev() {
        commits.push(CommitSummary {
            oid: oid(n),
            parents: if n > 11 { vec![oid(n - 1)] } else { vec![] },
            author_name: "Alice".into(),
            author_email: "alice@x.io".into(),
            timestamp: 1_700_000_000 + i64::from(n - 10) * 60,
            author_timestamp: 1_700_000_000 + i64::from(n - 10) * 60,
            subject: format!("older {n:02}"),
            body: String::new(),
        });
    }
    let mut main = local("main", 10);
    main.is_head = true;
    let expanded = RepoSnapshot {
        repo_name: "big-repo".into(),
        head_branch: Some("main".into()),
        head_oid: Some(oid(10)),
        refs: vec![main],
        commits: commits.into(),
        loaded_limit: 20,
        has_more_commits: false,
        ..Default::default()
    };

    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(expanded),
        epoch,
    });

    assert_eq!(ts.state().log.graph.visible_count(), 20);
    assert!(!ts.state().log.graph.has_load_more_row());
    assert_eq!(ts.state().log.graph.selected_idx, 7);
    assert_eq!(
        ts.state()
            .log
            .graph
            .selected_oid(ts.state().repo_snapshot.as_ref()),
        Some(selected_before),
        "selected commit OID must be preserved across LoadMore"
    );
    assert_eq!(
        ts.state().log.graph.scroll_offset,
        scroll_before,
        "viewport scroll_offset must be preserved losslessly across LoadMore"
    );
}

#[test]
fn enter_on_virtual_load_more_lands_on_first_new_commit_without_jumping_to_top() {
    let mut ts = TestSession::with_snapshot(paginated_snapshot(10, 10, true));
    ts.state_mut().commit_page_size = 10;
    ts.state_mut().log.graph.last_viewport_h = 5;

    // Jump to bottom (`G`): cursor lands on virtual row 10, scroll_offset = 6 (rows 6..=10).
    ts.dispatch(Action::LogEdge { bottom: true });
    assert!(ts.state().log.graph.is_cursor_on_load_more());
    assert_eq!(ts.state().log.graph.selected_idx, 10);
    assert_eq!(ts.state().log.graph.scroll_offset, 6);

    // Press Enter to load more commits.
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let epoch = ts
        .engine
        .latest_epoch(jbgit_core::RequestSlotId::RepoSnapshot);
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(paginated_snapshot(20, 20, false)),
        epoch,
    });

    assert_eq!(ts.state().log.graph.visible_count(), 20);
    assert_eq!(
        ts.state().log.graph.selected_idx,
        10,
        "cursor should advance to the first newly loaded commit rather than resetting to row 0"
    );
    assert_eq!(
        ts.state().log.graph.scroll_offset,
        6,
        "scroll_offset should remain anchored where the user pressed Enter"
    );
}

#[test]
fn log_load_more_key_action_has_keymap_and_i18n_parity() {
    use crate::config::{KeymapConfig, KeymapPreset};
    use crate::keymap::KeyAction;
    assert_eq!(KeyAction::parse("log_load_more"), KeyAction::LogLoadMore);
    assert_eq!(KeyAction::LogLoadMore.as_str(), "log_load_more");
    assert_eq!(
        KeyAction::LogLoadMore.footer_pill_key(),
        Some("view.footer.pill.log_load_more")
    );
    for locale in ["en-US", "zh-CN"] {
        let i18n = I18n::load(locale, None);
        assert_ne!(
            i18n.t("help.action.log_load_more"),
            "help.action.log_load_more"
        );
        assert_ne!(
            i18n.t("view.footer.pill.log_load_more"),
            "view.footer.pill.log_load_more"
        );
        assert_ne!(i18n.t("menu.log.load_more"), "menu.log.load_more");
    }
    for preset in [
        KeymapPreset::Default,
        KeymapPreset::Jetbrains,
        KeymapPreset::Vim,
    ] {
        let km = KeymapConfig::for_preset(preset.clone());
        let mut ts = TestSession::with_snapshot(paginated_snapshot(5, 5, true));
        ts.state_mut().config.keymap = km;
        assert!(
            crate::keymap::catalog::is_action_applicable(&KeyAction::LogLoadMore, ts.state()),
            "LogLoadMore should be applicable on preset {preset:?}"
        );
    }
}
