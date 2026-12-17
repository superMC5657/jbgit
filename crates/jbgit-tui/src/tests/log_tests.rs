//! Acceptance tests for the three-pane Log workbench, driven through
//! [`TestSession`] (`TuiSession` + `RecordingEngineBackend` + `TestHost`).

use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};
use jbgit_core::{
    CommitChangesBundle, CommitDetails, CommitSummary, DetailsKey, DiffContext, DiffHunk, DiffLine,
    DiffLineKind, FileChange, FileDiff, FileDiffKey, FileStatusKind, Oid, PaneId, PersonStamp,
    RefInfo, RefKind, RepoSnapshot, SplitterId, WorkspaceTab, apply_word_diff,
};
use jbgit_engine::{EngineEvent, TaskRequest};
use ratatui::buffer::Buffer;

use crate::app::{Action, ChangesHost, ModalLayer, PopupKind};
use crate::hit_test::{HitTarget, StageToolbarButton};
use crate::log_view::ChangesExpandState;

use super::TestSession;

fn oid(n: u8) -> Oid {
    Oid::from_bytes([n; 20])
}

const A1: u8 = 1;
const A2: u8 = 2;
const L1: u8 = 3;
const O1: u8 = 4;
const B1: u8 = 5;
const M: u8 = 6;

fn commit(n: u8, parents: &[u8], ts: i64, subject: &str) -> CommitSummary {
    CommitSummary {
        oid: oid(n),
        parents: parents.iter().map(|&p| oid(p)).collect(),
        author_name: if n.is_multiple_of(2) {
            "Alice".into()
        } else {
            "Bob".into()
        },
        author_email: if n.is_multiple_of(2) {
            "alice@x.io".into()
        } else {
            "bob@x.io".into()
        },
        timestamp: ts,
        author_timestamp: ts,
        subject: subject.to_string(),
        body: String::new(),
    }
}

fn local(name: &str, target: u8) -> RefInfo {
    RefInfo {
        name: name.into(),
        full_name: format!("refs/heads/{name}"),
        target_oid: oid(target),
        kind: RefKind::LocalBranch,
        upstream: None,
        ahead_behind: None,
        is_head: false,
    }
}

/// a1 ← a2 ← b1 (bugfix/ui); a1 ← l1 (feature/auth/login); a1 ← o1 (feature/auth/oauth);
/// m = merge(a2, o1) on main (HEAD, ↑2 ↓1 vs origin/main = a2).
fn fixture_session() -> TestSession {
    let mut main = local("main", M);
    main.is_head = true;
    main.upstream = Some("origin/main".into());
    main.ahead_behind = Some((2, 1));
    let snap = RepoSnapshot {
        repo_name: "demo".into(),
        head_branch: Some("main".into()),
        head_oid: Some(oid(M)),
        refs: vec![
            main,
            local("feature/auth/login", L1),
            local("feature/auth/oauth", O1),
            local("bugfix/ui", B1),
            RefInfo {
                name: "origin/main".into(),
                full_name: "refs/remotes/origin/main".into(),
                target_oid: oid(A2),
                kind: RefKind::RemoteBranch,
                upstream: None,
                ahead_behind: None,
                is_head: false,
            },
        ],
        commits: vec![
            commit(M, &[A2, O1], 60, "Merge oauth flow"),
            commit(B1, &[A2], 50, "fix ui glitch"),
            commit(L1, &[A1], 40, "login form"),
            commit(O1, &[A1], 30, "oauth flow"),
            commit(A2, &[A1], 20, "main work"),
            commit(A1, &[], 10, "initial"),
        ]
        .into(),
        user_name: Some("Alice".into()),
        user_email: Some("alice@x.io".into()),
        ..Default::default()
    };
    TestSession::with_snapshot(snap)
}

/// Lets the 120 ms text-filter debounce elapse via virtual clock.
fn settle_filter(ts: &mut TestSession) {
    let due = ts
        .state()
        .log
        .filter
        .text_apply_at
        .expect("debounced filter edit pending");
    let delta = due.saturating_duration_since(ts.now());
    ts.advance_by(delta);
}

fn screen_text(buf: &Buffer) -> Vec<String> {
    (0..buf.area.height)
        .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
        .collect()
}

fn selected_oid(ts: &TestSession) -> Oid {
    ts.state()
        .log_commit_at(ts.state().log.graph.selected_idx)
        .map(|c| c.oid)
        .unwrap()
}

fn row_of(ts: &TestSession, n: u8) -> usize {
    ts.state()
        .log
        .graph
        .cached
        .as_ref()
        .unwrap()
        .row_of_oid(&oid(n))
        .unwrap()
}

fn bundle_for(key: DetailsKey, changes: Vec<FileChange>) -> Arc<CommitChangesBundle> {
    let details = key
        .oids
        .iter()
        .map(|o| CommitDetails {
            oid: *o,
            parents: if *o == oid(M) {
                vec![oid(A2), oid(O1)]
            } else {
                vec![oid(A1)]
            },
            author: PersonStamp {
                name: "Alice".into(),
                email: "alice@x.io".into(),
                time: 60,
                offset_minutes: 0,
            },
            committer: PersonStamp {
                name: "Alice".into(),
                email: "alice@x.io".into(),
                time: 60,
                offset_minutes: 0,
            },
            message: "Merge oauth flow\n\nCloses #42\n\nSigned-off-by: Alice <alice@x.io>".into(),
            signature: Default::default(),
        })
        .collect();
    Arc::new(CommitChangesBundle {
        key,
        details,
        changes,
    })
}

fn change(path: &str, kind: FileStatusKind) -> FileChange {
    FileChange {
        path: path.into(),
        old_path: None,
        kind,
        additions: 3,
        deletions: 1,
        is_binary: false,
        exists_in_workdir: kind != FileStatusKind::Deleted,
        old_oid: None,
        new_oid: None,
    }
}

#[test]
fn folder_enter_filters_all_child_branches_and_esc_restores() {
    let mut ts = fixture_session();
    let _ = ts.render(140, 40);
    let folder_row = ts
        .state()
        .log
        .branches
        .rows
        .iter()
        .position(|r| ts.state().log.branches.model.nodes[r.node].key == "local:feature/auth")
        .expect("feature/auth folder row");
    ts.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    ts.dispatch(Action::SelectBranchRow(folder_row));
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);

    // login + oauth tips and their shared ancestor only.
    assert_eq!(ts.state().log.graph.visible_count(), 3);
    let mut include = ts.state().log.filter.spec.branch.include.clone();
    include.sort();
    assert_eq!(include, vec!["feature/auth/login", "feature/auth/oauth"]);

    // Esc on the tree (no speed-search query) clears the branch filter.
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(ts.state().log.filter.spec.branch.is_empty());
    assert_eq!(ts.state().log.graph.visible_count(), 6);

    // Ctrl+Click union: bugfix/ui + main.
    let _ = ts.render(140, 40);
    let idx_of = |ts: &TestSession, key: &str| {
        ts.state()
            .log
            .branches
            .rows
            .iter()
            .position(|r| ts.state().log.branches.model.nodes[r.node].key == key)
            .unwrap()
    };
    let bugfix = idx_of(&ts, "refs/heads/bugfix/ui");
    let main = idx_of(&ts, "refs/heads/main");
    ts.dispatch(Action::SelectBranchRow(bugfix));
    ts.dispatch(Action::BranchesToggleMulti(main));
    ts.dispatch(Action::BranchesApplyFilter);
    // bugfix/ui (b1, a2, a1) ∪ main (m, a2, o1, a1) = 5 commits.
    assert_eq!(ts.state().log.graph.visible_count(), 5);
}

#[test]
fn narrowing_the_log_returns_focus_from_the_hidden_tree_to_the_visible_graph() {
    let mut ts = fixture_session();
    ts.render(142, 30);
    ts.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    let branch_row = ts.state().log.branches.selected;
    let commit = selected_oid(&ts);
    ts.send_event(crossterm::event::Event::Resize(95, 24));
    let narrow = ts.render(95, 24);
    assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);
    assert_eq!(selected_oid(&ts), commit);
    let graph = ts.region_of(|t| matches!(t, HitTarget::Pane(PaneId::LogCommitTable)));
    assert_eq!(
        narrow[(graph.x, graph.y)].fg,
        ts.state().theme.border_focused
    );
    assert!(
        narrow[(graph.x + 1, graph.y)]
            .modifier
            .contains(ratatui::style::Modifier::BOLD)
    );
    ts.send_key(KeyCode::Down, KeyModifiers::NONE);
    assert_ne!(selected_oid(&ts), commit);
    assert_eq!(ts.state().log.branches.selected, branch_row);
    ts.render(142, 30);
    assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);

    // A deliberately reopened narrow tree remains usable.
    ts.render(95, 24);
    ts.dispatch(Action::ToggleBranchesPane);
    ts.render(95, 24);
    assert_eq!(ts.state().focused_pane, PaneId::LogBranchesTree);
}

#[test]
fn narrowing_the_log_defers_focus_repair_until_the_modal_closes() {
    let mut ts = fixture_session();
    ts.render(142, 30);
    ts.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    ts.dispatch(Action::OpenPopup {
        kind: PopupKind::ShortcutsHelp,
        initial_query: String::new(),
    });
    ts.render(95, 24);
    assert_eq!(ts.state().focused_pane, PaneId::LogBranchesTree);
    assert!(!ts.state().modal_stack.is_empty());
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    ts.render(95, 24);
    assert!(ts.state().modal_stack.is_empty());
    assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);
}

#[test]
fn log_graph_hint_moves_to_changes_without_switching_commits_or_stealing_filter_tab() {
    let mut ts = fixture_session();
    let buf = ts.render(142, 30);
    let commit = selected_oid(&ts);
    let graph = ts.region_of(|t| matches!(t, HitTarget::Pane(PaneId::LogCommitTable)));
    let row = super::row_text(&buf, graph.y);
    assert!(row.contains("Tab →"), "{row}");
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Right),
        graph.right() - 2,
        graph.y,
    );
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ContextMenu { .. })
    ));
    assert_eq!(selected_oid(&ts), commit);
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    ts.render(142, 30);
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        graph.right() - 2,
        graph.y,
    );
    assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
    assert_eq!(selected_oid(&ts), commit);
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    let bindings: crate::config::keymap_config::KeymapConfigOverlay = toml::from_str(
        r#"
[global]
prepend_keymap = [{ on = "<F6>", run = "focus_next" }]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&bindings);
    let row = super::row_text(&ts.render(142, 30), graph.y);
    assert!(row.contains("F6 →"), "{row}");
    ts.send_key(KeyCode::F(6), KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
    assert!(!super::row_text(&ts.render(142, 30), graph.y).contains(" → "));
}

#[test]
fn ahead_behind_badges_and_narrow_terminal_collapse() {
    let mut ts = fixture_session();
    let buf = ts.render(140, 30);
    let text = screen_text(&buf).join("\n");
    assert!(text.contains("HEAD (main)"), "{text}");
    assert!(text.contains("↑2 ↓1"), "{text}");
    assert!(
        ts.state()
            .splitter_containers
            .contains_key(&SplitterId::LogLeftHorizontal)
    );

    // < 110 columns: Branches pane folds into the `»` stripe.
    let buf = ts.render(100, 30);
    assert!(
        !ts.state()
            .splitter_containers
            .contains_key(&SplitterId::LogLeftHorizontal)
    );
    let lines = screen_text(&buf);
    assert!(lines[2].starts_with('»'), "{}", lines[2]);
    assert!(ts.state().log.branches.is_collapsed(100));

    // Widening restores it; Ctrl+B collapses it explicitly.
    let _ = ts.render(140, 30);
    assert!(
        ts.state()
            .splitter_containers
            .contains_key(&SplitterId::LogLeftHorizontal)
    );
    ts.send_key(KeyCode::Char('b'), KeyModifiers::CONTROL);
    let _ = ts.render(140, 30);
    assert!(
        !ts.state()
            .splitter_containers
            .contains_key(&SplitterId::LogLeftHorizontal)
    );
}

#[test]
fn text_regex_filter_hides_rows_and_speed_search_finds_branches() {
    let mut ts = fixture_session();
    let _ = ts.render(140, 30);
    ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
    assert!(ts.state().log.filter.editing_text);
    for c in "OAUTH".chars() {
        ts.send_key(KeyCode::Char(c), KeyModifiers::NONE);
    }
    // 'q' while typing must not quit.
    assert!(!ts.should_quit());
    // Typing is debounced: the graph is re-filtered once typing pauses.
    assert_eq!(ts.state().log.graph.visible_count(), 6);
    settle_filter(&mut ts);
    assert_eq!(ts.state().log.graph.visible_count(), 2);
    // Match case on → no hits.
    ts.send_key(KeyCode::Char('c'), KeyModifiers::ALT);
    assert_eq!(ts.state().log.graph.visible_count(), 0);
    ts.send_key(KeyCode::Char('c'), KeyModifiers::ALT);
    ts.send_key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    ts.send_key(KeyCode::Char('r'), KeyModifiers::ALT);
    for c in "^(fix|login)".chars() {
        ts.send_key(KeyCode::Char(c), KeyModifiers::NONE);
    }
    // `Esc` ends editing and applies the pending edit immediately.
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(ts.state().log.graph.visible_count(), 2);
    assert!(!ts.state().log.filter.editing_text);

    // Branch search (`tree_speed_search = false` by default): `j`/`k` navigate without
    // triggering search, while `/` starts explicit search filtering.
    ts.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    let before_row = ts.state().log.branches.selected;
    ts.send_key(KeyCode::Char('j'), KeyModifiers::NONE);
    assert!(!ts.state().log.branches.searching);
    assert!(ts.state().log.branches.query.is_empty());
    assert!(ts.state().log.branches.selected >= before_row);

    ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
    assert!(ts.state().log.branches.searching);
    for c in "oau".chars() {
        ts.send_key(KeyCode::Char(c), KeyModifiers::NONE);
    }
    let leaves: Vec<_> = ts
        .state()
        .log
        .branches
        .rows
        .iter()
        .filter(|r| r.expanded.is_none())
        .map(|r| ts.state().log.branches.model.nodes[r.node].label.clone())
        .collect();
    assert_eq!(leaves, vec!["oauth"]);
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(ts.state().log.branches.query.is_empty());
    assert!(!ts.state().log.branches.searching);

    // Enabling `tree_speed_search = true` restores direct typing speed search.
    ts.state_mut().config.keymap.tree_speed_search = true;
    for c in "oau".chars() {
        ts.send_key(KeyCode::Char(c), KeyModifiers::NONE);
    }
    let leaves_ss: Vec<_> = ts
        .state()
        .log
        .branches
        .rows
        .iter()
        .filter(|r| r.expanded.is_none())
        .map(|r| ts.state().log.branches.model.nodes[r.node].label.clone())
        .collect();
    assert_eq!(leaves_ss, vec!["oauth"]);
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(ts.state().log.branches.query.is_empty());
}

#[test]
fn log_arrows_select_rows_vertically_and_focus_visible_neighbors_horizontally() {
    use crate::config::{KeymapConfig, KeymapPreset};
    for preset in [
        KeymapPreset::Default,
        KeymapPreset::Jetbrains,
        KeymapPreset::Vim,
    ] {
        let mut ts = fixture_session();
        ts.state_mut().config.keymap = KeymapConfig::for_preset(preset);
        let footer = super::row_text(&ts.render(142, 30), 29);
        assert!(
            footer.contains("←  Branches") && footer.contains("→/Enter  Changes"),
            "{footer}"
        );
        ts.send_key(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(ts.state().log.graph.selected_idx, 1);
        ts.send_key(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(selected_oid(&ts), oid(M));

        // A merge used to open the parent picker. Focus must not navigate the DAG.
        ts.send_key(KeyCode::Right, KeyModifiers::NONE);
        assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
        assert!(ts.state().modal_stack.is_empty());
        assert_eq!(selected_oid(&ts), oid(M));
        ts.send_key(KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);

        ts.send_key(KeyCode::Down, KeyModifiers::SHIFT);
        let selection = |ts: &TestSession| {
            let g = &ts.state().log.graph;
            (
                g.selected_idx,
                g.selected_rows.clone(),
                g.anchor,
                g.back_history.clone(),
                g.forward_history.clone(),
            )
        };
        let before = selection(&ts);
        assert!(ts.state().log.graph.has_multi_selection());
        ts.take_requests();
        for _ in 0..8 {
            ts.send_key(KeyCode::Left, KeyModifiers::NONE);
            assert_eq!(ts.state().focused_pane, PaneId::LogBranchesTree);
            ts.send_key(KeyCode::Tab, KeyModifiers::NONE);
            ts.send_key(KeyCode::Right, KeyModifiers::NONE);
            assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
            ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
            assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);
            assert_eq!(selection(&ts), before);
            assert!(ts.state().modal_stack.is_empty());
        }
        assert!(ts.take_requests().is_empty());
        ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
    }
}

#[test]
fn log_arrows_follow_the_visible_tab_ring_in_both_directions() {
    use crate::config::{KeymapConfig, KeymapPreset};
    use crate::log_view::DiffPreviewDock;
    for preset in [
        KeymapPreset::Default,
        KeymapPreset::Jetbrains,
        KeymapPreset::Vim,
    ] {
        let mut ts = fixture_session();
        ts.state_mut().config.keymap = KeymapConfig::for_preset(preset);
        ts.state_mut().log.details.diff_preview = true;
        for dock in [
            DiffPreviewDock::Details,
            DiffPreviewDock::Bottom,
            DiffPreviewDock::Right,
        ] {
            ts.state_mut().log.details.diff_dock = dock;
            for (width, height) in [(44, 10), (62, 28), (95, 30), (142, 10), (170, 40)] {
                ts.render(width, height);
                let ring = ts.state().effective_focus_ring();
                if width == 170 {
                    assert_eq!(ring, WorkspaceTab::Log.focus_ring());
                    ts.dispatch(Action::FocusPane(PaneId::LogDetailsDiff));
                    let frame = screen_text(&ts.render(width, height)).join("\n");
                    assert_eq!(frame.matches('▌').count(), 1, "{dock:?}: {frame}");
                }
                for &from in &ring {
                    for (key, tab, mods) in [
                        (KeyCode::Left, KeyCode::BackTab, KeyModifiers::SHIFT),
                        (KeyCode::Right, KeyCode::Tab, KeyModifiers::NONE),
                    ] {
                        ts.dispatch(Action::FocusPane(from));
                        ts.send_key(tab, mods);
                        let expected = ts.state().focused_pane;
                        ts.dispatch(Action::FocusPane(from));
                        ts.send_key(key, KeyModifiers::NONE);
                        assert_eq!(
                            ts.state().focused_pane,
                            expected,
                            "{key:?} {dock:?} {from:?} {width}x{height}"
                        );
                        assert_eq!(from == expected, ring.len() == 1);
                        assert!(ts.state().modal_stack.is_empty());
                        assert_eq!(selected_oid(&ts), oid(M));
                    }
                }
            }
        }
        ts.send_key(KeyCode::Char('b'), KeyModifiers::CONTROL);
        ts.render(170, 40);
        ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
        ts.send_key(KeyCode::Left, KeyModifiers::NONE);
        assert_eq!(ts.state().focused_pane, PaneId::LogDetailsDiff);
        assert!(ts.state().log.branches.is_collapsed(170));
        ts.state_mut().log.details.diff.zoomed = true;
        ts.send_key(KeyCode::Right, KeyModifiers::NONE);
        assert!(ts.state().log.details.diff.zoomed);
        assert_eq!(ts.state().focused_pane, PaneId::LogDetailsDiff);
    }
}

#[test]
fn log_diff_inherits_stock_arrows_but_respects_independent_overrides() {
    use crate::config::AppConfig;
    use crate::keymap::{KeyAction, MatchResult, check_scopes};
    use crossterm::event::KeyEvent;
    let dir = tempfile::tempdir().unwrap();
    let presets = dir.path().join("keymaps");
    std::fs::create_dir(&presets).unwrap();
    // v0.2.6 Init Config copied these exact entries to the default preset.
    let stock = r#"[diff]
key_bindings = [
    { on = [ "<Left>" ], run = "diff_scroll_left", desc = "差异视图向左水平滚动" },
    { on = [ "<Right>" ], run = "diff_scroll_right", desc = "差异视图向右水平滚动" },
]
"#;
    std::fs::write(presets.join("default.toml"), stock).unwrap();
    let mut ts = fixture_session();
    ts.state_mut().log.details.diff_preview = true;
    ts.render(170, 40);
    ts.dispatch(Action::FocusPane(PaneId::LogDetailsDiff));
    let load = || AppConfig::load_from_layers(&[(dir.path(), false)]).keymap;
    ts.state_mut().config.keymap = load();
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
    ts.send_key(KeyCode::Right, KeyModifiers::NONE);
    ts.send_key(KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogBranchesTree);
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogDetailsDiff);
    ts.state_mut().config.keymap.merge_overlay(
        &toml::from_str(
            r#"
[log]
prepend_keymap = [
    { on = "<Tab>", run = "noop" },
    { on = "<Left>", run = "noop" },
]
"#,
        )
        .unwrap(),
    );
    for key in [KeyCode::Tab, KeyCode::Left] {
        ts.send_key(key, KeyModifiers::NONE);
        assert_eq!(ts.state().focused_pane, PaneId::LogDetailsDiff);
    }
    ts.send_key(KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogBranchesTree);
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogBranchesTree);
    ts.send_key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(ts.state().focused_pane, PaneId::LogDetailsDiff);
    let check = |ts: &TestSession, key, expected| {
        let event = KeyEvent::new(key, KeyModifiers::NONE);
        assert!(
            matches!(check_scopes(&[event], ts.state()), MatchResult::Exact(b) if b.run == expected)
        );
    };
    std::fs::write(
        presets.join("default.toml"),
        format!(
            r#"{stock}
prepend_keymap = [{{ on = "<Left>", run = "diff_scroll_left" }}]
append_keymap = [{{ on = "<Right>", run = "noop" }}]
"#
        ),
    )
    .unwrap();
    ts.state_mut().config.keymap = load();
    check(&ts, KeyCode::Left, KeyAction::DiffScrollLeft);
    check(&ts, KeyCode::Right, KeyAction::Noop);
    std::fs::write(presets.join("custom.toml"), stock).unwrap();
    std::fs::write(
        dir.path().join("jbgit.toml"),
        "[keymap]\npreset = \"custom\"",
    )
    .unwrap();
    ts.state_mut().config.keymap = load();
    check(&ts, KeyCode::Right, KeyAction::DiffScrollRight);
}

#[test]
fn branch_group_menu_folds_only_the_current_group() {
    let mut snap = (*fixture_session().state().repo_snapshot.clone().unwrap()).clone();
    snap.refs.push(RefInfo {
        full_name: "refs/tags/test".into(),
        kind: RefKind::Tag,
        ..local("test", A1)
    });
    let mut ts = TestSession::with_snapshot(snap);
    ts.render(170, 40);
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    for key in [
        "local",
        "remote",
        "remote:origin",
        "tags",
        "local:feature/auth",
    ] {
        let branches = &ts.state().log.branches;
        let idx = branches
            .rows
            .iter()
            .position(|r| branches.model.nodes[r.node].key == key)
            .unwrap();
        let initial = branches.rows[idx].expanded.unwrap();
        ts.dispatch(Action::SelectBranchRow(idx));
        ts.send_key(KeyCode::Right, KeyModifiers::NONE);
        ts.send_key(KeyCode::Left, KeyModifiers::NONE);
        for before in [initial, !initial] {
            assert_eq!(
                ts.state().log.branches.selected_row().unwrap().expanded,
                Some(before)
            );
            ts.render(170, 40);
            ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
            let label = if before {
                "Collapse Current Group"
            } else {
                "Expand Current Group"
            };
            let (items, selected, _) = super::top_menu(ts.state());
            assert_eq!(items[selected].label, label);
            ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
            let branches = &ts.state().log.branches;
            assert_eq!(branches.selected_node().unwrap().key, key);
            assert_eq!(branches.selected_row().unwrap().expanded, Some(!before));
            assert!(branches.settings.expansion.is_expanded("local:bugfix"));
        }
    }
    ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
    ts.dispatch(Action::SelectBranchRow(1));
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        ts.state()
            .log
            .branches
            .settings
            .expansion
            .is_expanded("local")
    );
    assert!(
        ts.state()
            .log
            .branches
            .settings
            .expansion
            .is_expanded("local:feature/auth")
    );
    ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
    ts.send_key(KeyCode::Char('m'), KeyModifiers::NONE);
    ts.send_key(KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogBranchesTree);
    assert!(ts.state().log.branches.searching);
    assert!(ts.take_git_ops().is_empty());
}

#[test]
fn nested_log_directory_menu_separates_current_from_collapse_all() {
    let mut ts = fixture_session();
    let slot = jbgit_core::RequestSlotId::LogCommitDetails;
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot,
        epoch: ts.state().request_slots.latest(slot).max(1),
        bundle: bundle_for(
            DetailsKey::single(oid(M)),
            ["1/A/a.rs", "1/B/b.rs", "2/c.rs"]
                .into_iter()
                .map(|path| change(path, FileStatusKind::Modified))
                .collect(),
        ),
    });
    ts.dispatch(Action::FocusPane(PaneId::LogChangesTree));
    ts.dispatch(Action::ChangesSelect(ChangesHost::Log, 1));
    ts.render(170, 40);
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    ts.send_key(KeyCode::Right, KeyModifiers::NONE);
    for (label, expanded) in [
        ("Collapse Current Directory", false),
        ("Expand Current Directory", true),
    ] {
        ts.render(170, 40);
        ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
        let (items, selected, _) = super::top_menu(ts.state());
        assert_eq!(items[selected].label, label);
        super::find_item(items, "Collapse All");
        ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
        let rows = ts.state().log.details.change_rows(&ts.state().diff_caches);
        let current = &rows[ts.state().log.details.changes.selected];
        assert_eq!(current.key, "1/A");
        assert_eq!(current.expanded, expanded);
        assert_eq!(rows.iter().any(|r| r.key == "1/A/a.rs"), expanded);
        for path in ["1/B/b.rs", "2/c.rs"] {
            assert!(rows.iter().any(|r| r.key == path));
        }
    }
    ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
    ts.dispatch(Action::ChangesSelect(ChangesHost::Log, 3));
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(ts.state().log.details.changes.collapsed.is_empty());
    ts.dispatch(Action::ChangesSelect(ChangesHost::Log, 1));
    ts.render(170, 40);
    ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
    let idx = super::menu_item_idx(super::top_menu(ts.state()).0, "Collapse All");
    ts.dispatch(Action::ContextMenuSetSelected { depth: 0, idx });
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let rows = ts.state().log.details.change_rows(&ts.state().diff_caches);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| !r.expanded));
    assert_eq!(rows[ts.state().log.details.changes.selected].key, "1");
    assert!(ts.take_git_ops().is_empty());
}

#[test]
fn log_arrows_respect_overrides_and_inline_input() {
    let mut ts = fixture_session();
    ts.render(142, 30);
    for key in ['/', 's', '?'] {
        ts.send_key(KeyCode::Char(key), KeyModifiers::NONE);
        for arrow in [KeyCode::Left, KeyCode::Right] {
            ts.send_key(arrow, KeyModifiers::NONE);
            assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);
            assert_eq!(selected_oid(&ts), oid(M));
        }
        ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    }
    let bindings: crate::config::keymap_config::KeymapConfigOverlay = toml::from_str(
        r#"
[log]
prepend_keymap = [
    { on = "<Tab>", run = "noop" },
    { on = "<Left>", run = "noop" },
    { on = "<Right>", run = "cursor_down" },
    { on = "<F6>", run = "nav_right" },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&bindings);
    let buf = ts.render(142, 30);
    let graph = ts.region_of(|t| matches!(t, HitTarget::Pane(PaneId::LogCommitTable)));
    assert!(!super::row_text(&buf, graph.y).contains("Tab →"));
    let footer = super::row_text(&buf, 29);
    assert!(!footer.contains('←') && !footer.contains('→'), "{footer}");
    assert!(footer.contains("F6"), "{footer}");
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    ts.send_key(KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);
    assert_eq!(ts.state().log.graph.selected_idx, 1);
    ts.send_key(KeyCode::F(6), KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
}

#[test]
fn hidden_log_neighbor_consumes_rebound_keys_without_falling_through() {
    let mut ts = fixture_session();
    let overlay: crate::config::keymap_config::KeymapConfigOverlay = toml::from_str(
        r#"
[global]
prepend_keymap = [{ on = "<Right>", run = "page_down", show_hint = true }]

[log]
prepend_keymap = [
    { on = "<PgDn>", run = "nav_right", show_hint = true },
    { on = "<Right>", run = "nav_right", show_hint = true },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&overlay);
    ts.render(44, 24);
    ts.send_key(KeyCode::Down, KeyModifiers::SHIFT);
    let (commit, range, anchor) = {
        let graph = &ts.state().log.graph;
        (selected_oid(&ts), graph.selected_rows.clone(), graph.anchor)
    };
    for key in [KeyCode::PageDown, KeyCode::Right] {
        ts.send_key(key, KeyModifiers::NONE);
        assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);
        assert_eq!(selected_oid(&ts), commit);
        assert_eq!(ts.state().log.graph.selected_rows, range);
        assert_eq!(ts.state().log.graph.anchor, anchor);
    }
    let footer = super::row_text(&ts.render(44, 24), 23);
    assert!(
        !footer.contains("→") && !footer.contains("PgDn"),
        "{footer}"
    );
    ts.render(142, 30);
    ts.send_key(KeyCode::PageDown, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
    assert_eq!(selected_oid(&ts), commit);
}

#[test]
fn log_diff_footer_respects_arrow_unbinding_but_keeps_a_live_chord() {
    let mut ts = fixture_session();
    ts.state_mut().log.details.diff_preview = true;
    ts.render(170, 40);
    ts.dispatch(Action::FocusPane(PaneId::LogDetailsDiff));
    let overlay = toml::from_str(
        r#"
[global]
prepend_keymap = [{ on = "<Left>", run = "nav_left", desc = "Cycle backward", show_hint = true }]
[log]
prepend_keymap = [{ on = "<Left>", run = "noop" }]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&overlay);
    let footer = super::row_text(&ts.render(170, 40), 39);
    assert!(!footer.contains("Cycle backward"), "{footer}");
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogDetailsDiff);
    assert!(ts.state().pending_keys.is_empty());

    let chord = toml::from_str(
        r#"
[diff]
prepend_keymap = [{ on = "<Left>", run = "noop" }]
append_keymap = [
    { on = ["<Left>", "<F6>", "<F7>"], run = "cursor_up" },
    { on = ["<Left>", "<F6>"], run = "nav_left", desc = "Cycle backward", show_hint = true },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&chord);
    let footer = super::row_text(&ts.render(170, 40), 39);
    assert!(footer.contains("← F6  Cycle backward"), "{footer}");
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogDetailsDiff);
    assert_eq!(ts.state().pending_keys.len(), 1);
    ts.send_key(KeyCode::F(6), KeyModifiers::NONE);
    assert!(ts.state().pending_keys.is_empty());
    assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
}

#[test]
fn log_focus_hints_skip_reserved_keys_and_prefer_explicit_aliases() {
    use crossterm::event::KeyEvent;

    let mut ts = fixture_session();
    let overlay: crate::config::keymap_config::KeymapConfigOverlay = toml::from_str(
        r#"
[log]
prepend_keymap = [
    { on = "<C-c>", run = "nav_right", show_hint = true },
    { on = ["<F7>", "<Esc>"], run = "nav_left", show_hint = true },
    { on = "n", run = "nav_right", show_hint = true },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&overlay);
    let footer = super::row_text(&ts.render(142, 30), 29);
    assert!(
        !footer.contains("Ctrl+C") && !footer.contains("F7"),
        "{footer}"
    );
    assert!(footer.contains("n/Enter  Changes"), "{footer}");
    assert!(matches!(
        crate::input::route_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ts.state()
        )
        .as_slice(),
        [Action::Quit]
    ));

    ts.send_key(KeyCode::F(7), KeyModifiers::NONE);
    assert!(!ts.state().pending_keys.is_empty());
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(ts.state().pending_keys.is_empty());
    assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);

    for c in "sflow".chars() {
        ts.send_key(KeyCode::Char(c), KeyModifiers::NONE);
    }
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(ts.state().log.speed_search.active && !ts.state().log.speed_search.editing);
    let footer = super::row_text(&ts.render(142, 30), 29);
    assert!(footer.contains("→/Enter  Changes"), "{footer}");
    assert!(!footer.contains("n/Enter"), "{footer}");
    assert!(matches!(
        crate::input::route_key(
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
            ts.state()
        )
        .as_slice(),
        [Action::LogSpeedSearchStep {
            forward: true,
            wrap: true
        }]
    ));

    let alias: crate::config::keymap_config::KeymapConfigOverlay = toml::from_str(
        r#"
[global]
append_keymap = [{ on = "<F6>", run = "nav_right", show_hint = true }]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&alias);
    let footer = super::row_text(&ts.render(142, 30), 29);
    assert!(footer.contains("F6/Enter  Changes"), "{footer}");
    ts.send_key(KeyCode::F(6), KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
}

#[test]
fn log_focus_hints_do_not_fall_back_to_unreachable_generic_pills() {
    use crossterm::event::KeyEvent;

    let mut ts = fixture_session();
    let overlay: crate::config::keymap_config::KeymapConfigOverlay = toml::from_str(
        r#"
[log]
prepend_keymap = [
    { on = "<C-c>", run = "nav_left", show_hint = true },
    { on = "<Left>", run = "noop" },
]

[branch]
prepend_keymap = [
    { on = "<F6>", run = "nav_left", desc = "Collapse branch tree", show_hint = true },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&overlay);
    let footer = super::row_text(&ts.render(142, 30), 29);
    assert!(
        !footer.contains("Ctrl+C") && !footer.contains('←'),
        "{footer}"
    );
    assert!(footer.contains("→"), "{footer}");
    assert!(matches!(
        crate::input::route_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ts.state()
        )
        .as_slice(),
        [Action::Quit]
    ));
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);
    ts.send_key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(ts.state().focused_pane, PaneId::LogBranchesTree);
    let footer = super::row_text(&ts.render(142, 30), 29);
    assert!(footer.contains("F6  Collapse branch tree"), "{footer}");
}

#[test]
fn shared_navigation_help_does_not_claim_to_focus_log_panes() {
    use crate::keymap::{HelpRow, KeyAction, build_help_rows};

    let mut ts = fixture_session();
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    for (locale, left, right) in [
        ("en-US", "Navigate left", "Navigate right"),
        ("zh-CN", "向左导航", "向右导航"),
    ] {
        ts.state_mut().i18n = Arc::new(crate::i18n::I18n::load(locale, None));
        let rows = build_help_rows(ts.state(), "");
        for (run, dir, conflict_key) in [
            (KeyAction::NavLeft, left, "h"),
            (KeyAction::NavRight, right, "l"),
        ] {
            let rows: Vec<_> = rows
                .iter()
                .filter_map(|row| match row {
                    HelpRow::Entry {
                        keys,
                        desc,
                        run: Some(action),
                        ..
                    } if *action == run => Some((keys, desc)),
                    _ => None,
                })
                .collect();
            assert!(rows.iter().any(|(keys, _)| keys.as_str() == conflict_key));
            assert!(
                rows.iter().all(|(_, desc)| desc.as_str() == dir),
                "{rows:?}"
            );
        }
    }
}

#[test]
fn parent_child_navigation_history_and_goto() {
    let mut ts = fixture_session();
    let _ = ts.render(140, 30);
    assert_eq!(selected_oid(&ts), oid(M));

    // An explicit Log remap can restore DAG navigation without changing other panes.
    let bindings: crate::config::keymap_config::KeymapConfigOverlay = toml::from_str(
        r#"
[log]
prepend_keymap = [
    { on = "<Left>", run = "goto_child" },
    { on = "<Right>", run = "goto_parent" },
]
"#,
    )
    .unwrap();
    ts.state_mut().config.keymap.merge_overlay(&bindings);
    ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
    let (items, _, _) = super::top_menu(ts.state());
    assert_eq!(
        super::find_item(items, "Go to Parent").shortcut.as_deref(),
        Some("→")
    );
    assert_eq!(
        super::find_item(items, "Go to Child").shortcut.as_deref(),
        Some("←")
    );
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    // On a 2-parent merge commit, remapped → opens ChooseParent; Enter picks parent[0] (A2).
    ts.send_key(KeyCode::Right, KeyModifiers::NONE);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ChooseParent { .. })
    ));
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        selected_oid(&ts),
        oid(A2),
        "→ + Enter jumps to parent[0] over unrelated rows"
    );
    // A2 has 2 visible children (M and B1), so ← opens ChooseChild; Enter picks the first child.
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    if matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ChooseChild { .. })
    ) {
        ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    }
    let child = selected_oid(&ts);
    assert!(child == oid(M) || child == oid(B1));

    ts.dispatch(Action::SelectLogRow(row_of(&ts, M)));
    ts.send_key(KeyCode::Right, KeyModifiers::SHIFT);
    assert_eq!(
        selected_oid(&ts),
        oid(O1),
        "Shift+→ jumps to the second parent"
    );

    ts.send_key(KeyCode::Left, KeyModifiers::ALT);
    assert_eq!(selected_oid(&ts), oid(M));
    ts.send_key(KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(selected_oid(&ts), oid(O1));

    // Ctrl+G opens Go-to; rendering the floating popup must not panic at any terminal size,
    // and Enter resolves refs and HEAD~N.
    ts.send_key(KeyCode::Char('g'), KeyModifiers::CONTROL);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::GoToRevision { .. })
    ));
    let _ = ts.render(140, 40);
    let _ = ts.render(20, 6);
    ts.type_str("HEAD~1");
    let _ = ts.render(140, 40);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(ts.state().modal_stack.is_empty());
    assert_eq!(selected_oid(&ts), oid(A2));
    ts.dispatch(Action::GoToRevision("feature/auth/login".into()));
    assert_eq!(selected_oid(&ts), oid(L1));
}

#[test]
fn debounced_details_lru_hit_and_multi_select_net_changes() {
    let mut ts = fixture_session();
    let _ = ts.render(140, 40);
    let _ = ts.take_requests();

    // Fast scrolling never issues requests directly; only the settled key is pending.
    for _ in 0..3 {
        ts.send_key(KeyCode::Down, KeyModifiers::NONE);
    }
    let reqs = ts.take_requests();
    assert!(
        !reqs
            .iter()
            .any(|(r, _)| matches!(r, TaskRequest::LoadCommitDetails { .. }))
    );
    let pending = ts
        .state()
        .log
        .details
        .pending
        .clone()
        .expect("pending details")
        .0;
    assert_eq!(pending.oids, vec![selected_oid(&ts)]);
    ts.advance_by(Duration::from_millis(35));
    let flushed = ts.take_requests();
    assert!(
        matches!(&flushed[..], [(TaskRequest::LoadCommitDetails { key: k, .. }, _)] if *k == pending)
    );

    // LRU hit: re-selecting a cached commit renders with 0 ms (no pending request).
    let top = DetailsKey::single(oid(M));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(
            top.clone(),
            vec![change("src/a.rs", FileStatusKind::Modified)],
        ),
        epoch: 7,
    });
    ts.dispatch(Action::SelectLogRow(0));
    assert!(ts.state().log.details.pending.is_none());
    assert_eq!(ts.state().log.details.changes.current_key, Some(top));

    // Shift+Down ×4 → 5 selected commits, one net-changes request.
    for _ in 0..4 {
        ts.send_key(KeyCode::Down, KeyModifiers::SHIFT);
    }
    let range_key = ts.state().log.details.changes.current_key.clone().unwrap();
    assert_eq!(range_key.oids.len(), 5);
    assert_eq!(range_key.oids[0], oid(M), "top-to-bottom visible order");
    let _ = ts.take_requests();
    ts.advance_by(Duration::from_millis(35));
    let flushed = ts.take_requests();
    assert!(
        matches!(&flushed[..], [(TaskRequest::LoadCommitDetails { key: k, .. }, _)] if *k == range_key)
    );

    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(
            range_key,
            vec![
                change("src/core/graph/a.rs", FileStatusKind::Modified),
                change("src/core/graph/b.rs", FileStatusKind::Added),
                change("README.md", FileStatusKind::Deleted),
            ],
        ),
        epoch: 8,
    });
    let buf = ts.render(140, 40);
    let text = screen_text(&buf).join("\n");
    assert!(text.contains("5 commits · 3 files  +9 -3"), "{text}");
    assert!(
        text.contains("src/core/graph"),
        "compact middle packages: {text}"
    );
    assert!(text.contains("5 commits selected"), "{text}");
}

#[test]
fn details_parent_link_click_jumps_and_diff_preview_word_highlight() {
    let mut ts = fixture_session();
    let key0 = DetailsKey::single(oid(M));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(
            key0.clone(),
            vec![change("src/lib.rs", FileStatusKind::Modified)],
        ),
        epoch: 1,
    });
    let buf = ts.render(160, 40);
    let lines = screen_text(&buf);
    let text = lines.join("\n");
    assert!(text.contains("Signed-off-by"), "{text}");
    assert!(text.contains("#42"), "{text}");

    // Click the second parent's short hash in the details panel.
    let short = oid(O1).short();
    let (y, line) = lines
        .iter()
        .enumerate()
        .find(|(_, l)| l.contains("Parents") && l.contains(&short))
        .expect("parents line");
    let byte = line.find(&short).unwrap();
    let x = unicode_width::UnicodeWidthStr::width(&line[..byte]) as u16;
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), x, y as u16);
    assert_eq!(selected_oid(&ts), oid(O1));
    assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);

    // Back to the merge; open the inline diff preview for its file.
    ts.dispatch(Action::JumpToCommit(oid(M)));
    ts.dispatch(Action::FocusPane(PaneId::LogChangesTree));
    let file_row = ts
        .state()
        .log
        .details
        .change_rows(&ts.state().diff_caches)
        .iter()
        .position(|r| r.label == "lib.rs")
        .unwrap();
    ts.dispatch(Action::ChangesSelect(ChangesHost::Log, file_row));
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let diff_key = FileDiffKey {
        details: key0,
        path: "src/lib.rs".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    };
    let reqs = ts.take_requests();
    assert!(
        reqs.iter()
            .any(|(r, _)| matches!(r, TaskRequest::LoadFileDiff { key: k, .. } if *k == diff_key)),
        "{reqs:?}"
    );

    let line = |kind, old, new, text: &str| DiffLine {
        kind,
        old_lineno: old,
        new_lineno: new,
        text: text.into(),
        word_ranges: Vec::new(),
    };
    let mut hunk = DiffHunk {
        header: "@@ -1,3 +1,3 @@ fn main".into(),
        lines: vec![
            line(DiffLineKind::Context, Some(1), Some(1), "fn main() {"),
            line(DiffLineKind::Deleted, Some(2), None, "    call(alpha);"),
            line(DiffLineKind::Added, None, Some(2), "    call(omega);"),
            line(DiffLineKind::Context, Some(3), Some(3), "}"),
        ],
    };
    apply_word_diff(&mut hunk);
    ts.deliver_engine_event(EngineEvent::FileDiffLoaded {
        slot: jbgit_core::RequestSlotId::LogFileDiff,
        diff: Arc::new(FileDiff {
            key: diff_key,
            hunks: vec![hunk],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        }),
        epoch: 1,
    });
    let buf = ts.render(160, 40);
    let lines = screen_text(&buf);
    let (y, l) = lines
        .iter()
        .enumerate()
        .find(|(_, l)| l.contains("call(omega)"))
        .expect("added line rendered");
    let byte = l.find("omega").unwrap();
    let x = unicode_width::UnicodeWidthStr::width(&l[..byte]) as u16;
    assert_eq!(
        buf[(x, y as u16)].bg,
        ts.state().theme.diff_add_word_bg,
        "word-level highlight"
    );
    let paren = x - 1;
    assert_eq!(
        buf[(paren, y as u16)].bg,
        ts.state().theme.diff_add_bg,
        "line-level highlight"
    );

    // F4 zooms to full screen; Esc returns.
    ts.send_key(KeyCode::F(4), KeyModifiers::NONE);
    assert!(ts.state().log.details.diff.zoomed);
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(!ts.state().log.details.diff.zoomed);
}

#[test]
fn filter_editor_popup_applies_user_and_date_dimensions() {
    let mut ts = fixture_session();
    let _ = ts.render(140, 30);
    ts.dispatch(Action::OpenPopup {
        kind: PopupKind::FilterEditor(crate::log_view::FilterField::User),
        initial_query: String::new(),
    });
    ts.send_key(KeyCode::Char('@'), KeyModifiers::NONE);
    ts.send_key(KeyCode::Tab, KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(ts.state().log.filter.spec.user.users, vec!["@me"]);
    // Alice authored the even-numbered commits: a2, o1, m.
    assert_eq!(ts.state().log.graph.visible_count(), 3);

    ts.dispatch(Action::ApplyFilterField {
        field: crate::log_view::FilterField::Date,
        expr: "garbage".into(),
    });
    assert!(
        ts.state()
            .status_notice
            .as_deref()
            .unwrap_or("")
            .contains("cannot parse")
    );
    ts.dispatch(Action::ClearAllFilters);
    assert_eq!(ts.state().log.graph.visible_count(), 6);
}

#[test]
fn clear_branch_filter_button_and_diff_dock_modes() {
    use crate::log_view::DiffPreviewDock;

    let mut ts = fixture_session();
    let _ = ts.render(140, 40);
    ts.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    let folder_row = ts
        .state()
        .log
        .branches
        .rows
        .iter()
        .position(|r| ts.state().log.branches.model.nodes[r.node].key == "local:feature/auth")
        .unwrap();
    ts.dispatch(Action::SelectBranchRow(folder_row));
    ts.dispatch(Action::BranchesApplyFilter);
    assert!(!ts.state().log.filter.spec.branch.is_empty());

    let buf = ts.render(140, 40);
    let lines = screen_text(&buf);
    let (y, line) = lines
        .iter()
        .enumerate()
        .find(|(_, l)| l.contains("[Clear Branch Filter]"))
        .expect("[Clear Branch Filter] button rendered");
    let byte = line.find("[Clear Branch Filter]").unwrap();
    let x = unicode_width::UnicodeWidthStr::width(&line[..byte]) as u16;
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), x, y as u16);
    assert!(ts.state().log.filter.spec.branch.is_empty());

    // Diff preview dock modes: Details -> Right (4th col) -> Bottom -> Details.
    ts.dispatch(Action::SelectLogRow(0));
    let key0 = DetailsKey::single(oid(M));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(key0, vec![change("src/lib.rs", FileStatusKind::Modified)]),
        epoch: 1,
    });
    ts.dispatch(Action::ChangesSelect(ChangesHost::Log, 1));
    ts.dispatch(Action::ToggleDiffPreview);
    assert_eq!(ts.state().log.details.diff_dock, DiffPreviewDock::Details);

    ts.dispatch(Action::DiffCycleDock);
    assert_eq!(ts.state().log.details.diff_dock, DiffPreviewDock::Right);
    let term_right = ts.render(180, 40);
    let txt_right = screen_text(&term_right).join("\n");
    assert!(txt_right.contains("Signed-off-by"), "{txt_right}");
    assert!(txt_right.contains("Diff · src/lib.rs"), "{txt_right}");

    ts.dispatch(Action::DiffCycleDock);
    assert_eq!(ts.state().log.details.diff_dock, DiffPreviewDock::Bottom);
    let term_bot = ts.render(140, 48);
    let txt_bot = screen_text(&term_bot).join("\n");
    assert!(txt_bot.contains("Closes #42"), "{txt_bot}");
    assert!(txt_bot.contains("Diff · src/lib.rs"), "{txt_bot}");
}

#[test]
fn mouse_drag_select_parent_chooser_and_lru_recency() {
    let mut ts = fixture_session();
    let buf = ts.render(140, 40);
    let lines = screen_text(&buf);
    let row_y = |subj: &str| {
        lines
            .iter()
            .enumerate()
            .find(|(_, l)| l.contains(subj))
            .map(|(y, l)| (y as u16, l.find(subj).unwrap()))
            .unwrap()
    };
    let (y0, b0) = row_y("Merge oauth flow");
    let (y2, b2) = row_y("login form");
    let x0 = unicode_width::UnicodeWidthStr::width(&lines[y0 as usize][..b0]) as u16;
    let x2 = unicode_width::UnicodeWidthStr::width(&lines[y2 as usize][..b2]) as u16;

    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), x0, y0);
    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), x2, y2);
    ts.send_mouse(MouseEventKind::Up(MouseButton::Left), x2, y2);
    assert_eq!(ts.state().log.graph.selected_range(), 0..=2);

    // Parent chooser popup: `m` on merge M, then `2` jumps to second parent O1.
    ts.dispatch(Action::SelectLogRow(row_of(&ts, M)));
    ts.send_key(KeyCode::Char('m'), KeyModifiers::NONE);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ChooseParent { .. })
    ));
    ts.send_key(KeyCode::Char('2'), KeyModifiers::NONE);
    assert!(ts.state().modal_stack.is_empty());
    assert_eq!(selected_oid(&ts), oid(O1));

    // LRU recency: touching the oldest cached key prevents its eviction.
    let key_m = DetailsKey::single(oid(M));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(key_m.clone(), vec![]),
        epoch: 10,
    });
    for i in 1..crate::log_view::DETAILS_CACHE_CAPACITY {
        let mut bytes = [0u8; 20];
        bytes[..8].copy_from_slice(&(i as u64 + 1000).to_le_bytes());
        let k = DetailsKey::single(Oid::from_bytes(bytes));
        ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
            slot: jbgit_core::RequestSlotId::LogCommitDetails,
            bundle: bundle_for(k, vec![]),
            epoch: 10 + i as u64,
        });
    }
    assert!(ts.state().diff_caches.details.contains(&key_m));
    // Re-selecting row 0 (oid M) must promote `key_m` to most-recently-used.
    ts.dispatch(Action::SelectLogRow(0));
    // Insert one more entry; `key_m` must survive because it was touched.
    let extra = DetailsKey::single(Oid::from_bytes([99; 20]));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(extra, vec![]),
        epoch: 999,
    });
    assert!(
        ts.state().diff_caches.details.contains(&key_m),
        "LRU must keep recently accessed entry"
    );
}

#[test]
fn render_50k_commits_viewport_virtualized() {
    let count = 50_000usize;
    let oid_u = |n: usize| {
        let mut bytes = [0u8; 20];
        bytes[..8].copy_from_slice(&(n as u64).to_le_bytes());
        Oid::from_bytes(bytes)
    };
    let mut commits = Vec::with_capacity(count);
    for i in 0..count {
        let mut parents = Vec::with_capacity(2);
        if i + 1 < count {
            parents.push(oid_u(i + 1));
        }
        if i % 64 == 0 && i + 17 < count {
            parents.push(oid_u(i + 17));
        }
        commits.push(CommitSummary {
            oid: oid_u(i),
            parents,
            author_name: "Alice".into(),
            author_email: "alice@x.io".into(),
            timestamp: (count - i) as i64,
            author_timestamp: (count - i) as i64,
            subject: format!("commit {i}"),
            body: String::new(),
        });
    }
    let snap = RepoSnapshot {
        repo_name: "bench50k".into(),
        head_branch: Some("main".into()),
        head_oid: Some(oid_u(0)),
        refs: vec![RefInfo {
            name: "main".into(),
            full_name: "refs/heads/main".into(),
            target_oid: oid_u(0),
            kind: RefKind::LocalBranch,
            upstream: None,
            ahead_behind: None,
            is_head: true,
        }],
        commits: commits.into(),
        ..Default::default()
    };
    let mut ts = TestSession::with_snapshot(snap);
    // Warm graph cache once.
    let _ = ts.render(160, 45);

    let frames = 60;
    let start = std::time::Instant::now();
    for i in 0..frames {
        ts.dispatch(Action::SelectLogRow((i * 100) % count));
        let _ = ts.render(160, 45);
    }
    let per_frame = start.elapsed() / frames as u32;
    eprintln!("50k-commit render_app per frame: {per_frame:?}");
}

#[test]
fn changes_toolbar_expand_collapse_buttons_reflect_tree_state() {
    let mut ts = fixture_session();
    let key0 = DetailsKey::single(oid(M));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(
            key0,
            vec![
                change("src/a.rs", FileStatusKind::Modified),
                change("src/nested/b.rs", FileStatusKind::Added),
                change("tests/c.rs", FileStatusKind::Modified),
            ],
        ),
        epoch: 1,
    });

    let find_glyph = |buf: &Buffer, glyph: &str| -> (u16, u16) {
        let lines = screen_text(buf);
        for (y, line) in lines.iter().enumerate() {
            if let Some(byte) = line.find(glyph) {
                let x = unicode_width::UnicodeWidthStr::width(&line[..byte]) as u16;
                return (x, y as u16);
            }
        }
        panic!("glyph {glyph} not found in:\n{}", lines.join("\n"));
    };

    // Initial state: all directories expanded -> ⊕ active, ⊖ inactive.
    let buf = ts.render(140, 40);
    let (ex_x, ex_y) = find_glyph(&buf, "⊕");
    let (co_x, co_y) = find_glyph(&buf, "⊖");
    assert_eq!(buf[(ex_x, ex_y)].fg, ts.state().theme.fg_bright);
    assert_eq!(
        buf[(ex_x, ex_y)].bg,
        ts.state().theme.bg_selection_unfocused
    );
    assert_eq!(buf[(co_x, co_y)].fg, ts.state().theme.fg_muted);
    assert_eq!(buf[(co_x, co_y)].bg, ts.state().theme.bg_panel);

    // Click ⊖ -> all root dirs collapsed -> ⊕ inactive, ⊖ active.
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), co_x, co_y);
    let buf = ts.render(140, 40);
    assert_eq!(buf[(ex_x, ex_y)].fg, ts.state().theme.fg_muted);
    assert_eq!(buf[(ex_x, ex_y)].bg, ts.state().theme.bg_panel);
    assert_eq!(buf[(co_x, co_y)].fg, ts.state().theme.fg_bright);
    assert_eq!(
        buf[(co_x, co_y)].bg,
        ts.state().theme.bg_selection_unfocused
    );

    // Expand only `src` -> mixed state -> neither ⊕ nor ⊖ active.
    ts.state_mut().log.details.changes.collapsed.remove("src");
    let buf = ts.render(140, 40);
    assert_eq!(buf[(ex_x, ex_y)].fg, ts.state().theme.fg_muted);
    assert_eq!(buf[(ex_x, ex_y)].bg, ts.state().theme.bg_panel);
    assert_eq!(buf[(co_x, co_y)].fg, ts.state().theme.fg_muted);
    assert_eq!(buf[(co_x, co_y)].bg, ts.state().theme.bg_panel);

    // Click ⊕ -> all expanded again -> ⊕ active, ⊖ inactive.
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), ex_x, ex_y);
    let buf = ts.render(140, 40);
    assert_eq!(buf[(ex_x, ex_y)].fg, ts.state().theme.fg_bright);
    assert_eq!(
        buf[(ex_x, ex_y)].bg,
        ts.state().theme.bg_selection_unfocused
    );
    assert_eq!(buf[(co_x, co_y)].fg, ts.state().theme.fg_muted);
    assert_eq!(buf[(co_x, co_y)].bg, ts.state().theme.bg_panel);

    assert_eq!(
        ts.state()
            .log
            .details
            .changes
            .expand_state(&ts.state().diff_caches),
        ChangesExpandState::AllExpanded
    );

    // Collapse only a nested dir (`src/nested`) -> mixed state -> neither active.
    ts.state_mut()
        .log
        .details
        .changes
        .collapsed
        .insert("src/nested".into());
    assert_eq!(
        ts.state()
            .log
            .details
            .changes
            .expand_state(&ts.state().diff_caches),
        ChangesExpandState::Mixed
    );

    // Flat mode (`GroupByDir` off) -> neither active.
    ts.state_mut().log.details.changes.collapsed.clear();
    ts.dispatch(Action::ChangesToggleGroupByDir(ChangesHost::Log));
    assert_eq!(
        ts.state()
            .log
            .details
            .changes
            .expand_state(&ts.state().diff_caches),
        ChangesExpandState::Unavailable
    );
}

#[test]
fn changes_tree_enter_on_file_opens_and_focuses_diff_without_toggling_off() {
    let mut ts = fixture_session();
    let key0 = DetailsKey::single(oid(M));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(key0, vec![change("src/lib.rs", FileStatusKind::Modified)]),
        epoch: 1,
    });
    ts.dispatch(Action::FocusPane(PaneId::LogChangesTree));
    // Row 0 is `src`, Row 1 is `lib.rs` (auto-selected on load). Move onto dir row 0 first.
    ts.dispatch(Action::ChangesSelect(ChangesHost::Log, 0));
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        !ts.state().log.details.diff_preview,
        "Enter on dir only collapses dir"
    );
    assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE); // re-expand `src`

    let file_row = ts
        .state()
        .log
        .details
        .change_rows(&ts.state().diff_caches)
        .iter()
        .position(|r| r.label == "lib.rs")
        .unwrap();
    ts.dispatch(Action::ChangesSelect(ChangesHost::Log, file_row));

    // Enter on file opens diff preview AND focuses LogDetailsDiff.
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(ts.state().log.details.diff_preview);
    assert_eq!(ts.state().focused_pane, PaneId::LogDetailsDiff);

    // Go back to LogChangesTree while keeping diff_preview open,
    // pressing Enter on a file again keeps diff_preview open and focuses LogDetailsDiff.
    ts.dispatch(Action::FocusPane(PaneId::LogChangesTree));
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(ts.state().log.details.diff_preview);
    assert_eq!(ts.state().focused_pane, PaneId::LogDetailsDiff);

    // Esc from LogDetailsDiff closes diff_preview and returns focus to LogChangesTree.
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(!ts.state().log.details.diff_preview);
    assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
}

#[test]
fn commit_stage_toolbar_highlights_on_hover() {
    let mut ts = fixture_session();
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    let tracked = ts.state().i18n.t("view.commit.toolbar_tracked").to_string();
    let buf = ts.render(140, 40);
    let lines = screen_text(&buf);
    let (rx, ry) = lines
        .iter()
        .enumerate()
        .find_map(|(y, line)| {
            if !line.contains(&tracked) {
                return None;
            }
            line.find("↻").map(|byte| {
                (
                    unicode_width::UnicodeWidthStr::width(&line[..byte]) as u16,
                    y as u16,
                )
            })
        })
        .expect("stage toolbar refresh button not found");
    assert_eq!(buf[(rx, ry)].fg, ts.state().theme.fg_muted);
    assert_eq!(buf[(rx, ry)].bg, ts.state().theme.bg_panel);

    ts.state_mut().hover_target = Some(HitTarget::StageToolbar(StageToolbarButton::Refresh));
    let buf = ts.render(140, 40);
    assert_eq!(buf[(rx, ry)].fg, ts.state().theme.fg_bright);
    assert_eq!(buf[(rx, ry)].bg, ts.state().theme.bg_hover);
}

// ── Large-repo filtering & containing branches ──

#[test]
fn text_filter_typing_is_debounced_into_one_graph_rebuild() {
    let mut ts = fixture_session();
    let _ = ts.render(140, 30);
    let generation = ts.state().log.graph.filter_generation;
    let builds = ts.state().log.graph.cached.as_ref().unwrap().visible_builds;

    ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
    ts.type_str("oauth");
    // Echo is immediate, the 50k-commit re-projection is not.
    assert_eq!(ts.state().log.filter.spec.text.query, "oauth");
    assert_eq!(ts.state().log.graph.filter_generation, generation);
    assert_eq!(
        ts.state().log.graph.cached.as_ref().unwrap().visible_builds,
        builds
    );
    let due = ts.state().log.filter.text_apply_at.expect("debounce armed");
    assert!(ts.next_deadline().is_some_and(|d| d <= due));

    // Not yet due → still nothing.
    let almost_due = due - Duration::from_millis(1);
    let _ = ts
        .session
        .advance_to(almost_due, Some(&ts.engine), &mut ts.host);
    assert_eq!(ts.state().log.graph.filter_generation, generation);

    settle_filter(&mut ts);
    assert!(ts.state().log.filter.text_apply_at.is_none());
    assert_eq!(
        ts.state().log.graph.filter_generation,
        generation.wrapping_add(1)
    );
    assert_eq!(
        ts.state().log.graph.cached.as_ref().unwrap().visible_builds,
        builds + 1
    );
    assert_eq!(ts.state().log.graph.visible_count(), 2);
}

#[test]
fn snapshot_reload_with_active_filter_projects_visible_graph_once() {
    let mut ts = fixture_session();
    let _ = ts.render(140, 30);
    ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
    ts.type_str("oauth");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(ts.state().log.graph.visible_count(), 2);

    // Same commits, new snapshot Arc (e.g. a watcher refresh).
    let reloaded = Arc::new((**ts.state().repo_snapshot.as_ref().unwrap()).clone());
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: reloaded,
        epoch: 2,
    });
    let _ = ts.render(140, 30);
    let cached = ts.state().log.graph.cached.as_ref().unwrap();
    assert_eq!(
        cached.visible_builds, 1,
        "no throw-away unfiltered projection"
    );
    assert_eq!(ts.state().log.graph.visible_count(), 2);
}

#[test]
fn commit_details_show_only_direct_tags_even_while_branches_refresh() {
    for tag_index in [0, 1] {
        check_commit_detail_tags(tag_index);
    }
}

fn check_commit_detail_tags(tag_index: usize) {
    let mut snap = (**fixture_session().state().repo_snapshot.as_ref().unwrap()).clone();
    let tag = |name: &str, target| RefInfo {
        full_name: format!("refs/tags/{name}"),
        kind: RefKind::Tag,
        ..local(name, target)
    };
    // A tag can share a short name with a branch, in either ref order.
    snap.refs.insert(tag_index, tag("main", A2));
    snap.refs.extend([tag("v1", A2), tag("v2", M)]);
    let mut ts = TestSession::with_snapshot(snap.clone());
    ts.host.defer_async_jobs = true;
    ts.render(180, 48);
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(DetailsKey::single(oid(A2)), vec![]),
        epoch: 1,
    });
    ts.dispatch(Action::SelectLogRow(row_of(&ts, A2)));
    ts.advance_by(Duration::from_millis(35));
    let job = ts.host.pending_containing.pop().unwrap();
    let detail = |ts: &mut TestSession, key: &str| {
        let label = ts.state().i18n.t(key).to_string();
        screen_text(&ts.render(180, 48))
            .iter()
            .filter_map(|line| line.rsplit('│').next())
            .find_map(|line| line.rsplit_once(&label).map(|(_, s)| s.trim().to_owned()))
    };
    let tags = "view.log_details.tags_label";
    assert_eq!(detail(&mut ts, tags).as_deref(), Some("main, v1"));
    let names = job.run().unwrap();
    assert_eq!(names.iter().filter(|n| *n == "main").count(), 1);
    assert!(!names.iter().any(|n| n == "v1" || n == "v2"));
    ts.deliver_ui_async(crate::app::UiAsyncEvent::ContainingBranches {
        oid: job.oid,
        token: job.token,
        names,
    });
    assert_eq!(detail(&mut ts, tags).as_deref(), Some("main, v1"));
    assert!(
        detail(&mut ts, "view.log_details.branches_label")
            .unwrap()
            .split(", ")
            .any(|n| n == "main")
    );

    snap.refs.remove(tag_index);
    snap.refs
        .iter_mut()
        .find(|r| r.name == "v1")
        .unwrap()
        .target_oid = oid(M);
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(snap),
        epoch: 2,
    });
    assert_eq!(detail(&mut ts, tags), None);

    ts.dispatch(Action::SelectLogRow(row_of(&ts, M)));
    ts.advance_by(Duration::from_millis(35));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(DetailsKey::single(oid(M)), vec![]),
        epoch: 3,
    });
    assert_eq!(detail(&mut ts, tags).as_deref(), Some("v1, v2"));
}

#[test]
fn commit_detail_refs_ignore_stale_indices_during_graph_rebuild() {
    let mut ts = fixture_session();
    ts.render(180, 48);
    let mut snap = (**ts.state().repo_snapshot.as_ref().unwrap()).clone();
    // Replace a branch with a same-named tag while retaining the old graph.
    snap.refs[0] = RefInfo {
        full_name: "refs/tags/main".into(),
        kind: RefKind::Tag,
        ..local("main", A2)
    };
    let snap = Arc::new(snap);
    let names = ["main".into(), "origin/main".into(), "bugfix/ui".into()];
    let graph = &ts.state().log.graph;
    let (branches, tags) = graph.commit_detail_refs(&snap, oid(A2), &names);
    assert_eq!(branches, ["origin/main", "bugfix/ui"]);
    assert_eq!(tags, ["main"]);
    assert!(graph.commit_detail_refs(&snap, oid(A1), &[]).1.is_empty());
}

#[test]
fn containing_branches_are_computed_off_thread_and_memoised() {
    let mut ts = fixture_session();
    ts.host.defer_async_jobs = true;
    let _ = ts.render(140, 40);
    let row = row_of(&ts, A2);
    ts.host.pending_containing.clear();
    ts.dispatch(Action::SelectLogRow(row));
    ts.advance_by(Duration::from_millis(35));
    let job = ts
        .host
        .pending_containing
        .pop()
        .expect("containing-branch walk is deferred to a background job");
    assert_eq!(job.oid, oid(A2));
    // The UI thread did not walk the graph.
    assert!(ts.state().log.details.containing.is_none());

    let names = job.run().expect("current token");
    assert!(names.iter().any(|n| n == "main"));
    assert!(names.iter().any(|n| n == "bugfix/ui"));
    ts.deliver_ui_async(crate::app::UiAsyncEvent::ContainingBranches {
        oid: job.oid,
        token: job.token,
        names: names.clone(),
    });
    assert_eq!(
        ts.state().log.details.containing,
        Some((oid(A2), names.clone()))
    );

    // A stale result (superseded epoch) is ignored.
    ts.host.pending_containing.clear();
    ts.dispatch(Action::SelectLogRow(row_of(&ts, L1)));
    ts.advance_by(Duration::from_millis(35));
    let l1_job = ts.host.pending_containing.pop().unwrap();
    let stale_token = l1_job.token;
    ts.state_mut().log.details.containing_slot.invalidate();
    ts.deliver_ui_async(crate::app::UiAsyncEvent::ContainingBranches {
        oid: l1_job.oid,
        token: stale_token,
        names: vec!["bogus".into()],
    });
    assert!(
        ts.state()
            .log
            .details
            .containing_cache
            .peek(&oid(L1))
            .is_none()
    );

    // Re-selecting a memoised commit needs no new walk.
    ts.host.pending_containing.clear();
    ts.dispatch(Action::SelectLogRow(row));
    ts.advance_by(Duration::from_millis(35));
    assert!(ts.host.pending_containing.is_empty());
    assert_eq!(
        ts.state().log.details.containing,
        Some((oid(A2), names.clone()))
    );

    // A snapshot reload clears the cache and schedules a fresh walk while keeping
    // the previous containing-branch display until the refreshed result lands.
    let mut reloaded = (**ts.state().repo_snapshot.as_ref().unwrap()).clone();
    reloaded.refs.push(RefInfo {
        name: "release".into(),
        full_name: "refs/heads/release".into(),
        target_oid: oid(A2),
        kind: RefKind::LocalBranch,
        upstream: None,
        ahead_behind: None,
        is_head: false,
    });
    ts.host.pending_containing.clear();
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(reloaded),
        epoch: 2,
    });
    assert_eq!(ts.state().log.details.containing, Some((oid(A2), names)));
    assert!(
        ts.state()
            .log
            .details
            .containing_cache
            .peek(&oid(A2))
            .is_none()
    );
    let refresh_job = ts
        .host
        .pending_containing
        .pop()
        .expect("snapshot reload must recompute containing branches");
    let updated_names = refresh_job.run().expect("fresh token");
    assert!(updated_names.iter().any(|n| n == "release"));
    ts.deliver_ui_async(crate::app::UiAsyncEvent::ContainingBranches {
        oid: refresh_job.oid,
        token: refresh_job.token,
        names: updated_names.clone(),
    });
    assert_eq!(
        ts.state().log.details.containing,
        Some((oid(A2), updated_names))
    );
}

#[test]
fn deleted_refs_and_dropped_commits_never_render_stale_containing_branches() {
    let mut ts = fixture_session();
    ts.host.defer_async_jobs = true;
    let _ = ts.render(140, 40);

    let key = DetailsKey::single(oid(B1));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(key, vec![]),
        epoch: 1,
    });
    ts.dispatch(Action::SelectLogRow(row_of(&ts, B1)));
    ts.advance_by(Duration::from_millis(35));
    let job = ts.host.pending_containing.pop().unwrap();
    let names = job.run().unwrap();
    assert!(names.iter().any(|n| n == "bugfix/ui"));
    ts.deliver_ui_async(crate::app::UiAsyncEvent::ContainingBranches {
        oid: job.oid,
        token: job.token,
        names,
    });

    // 1. Deleted ref disappears immediately on render before async re-walk lands.
    let mut no_bugfix = (**ts.state().repo_snapshot.as_ref().unwrap()).clone();
    no_bugfix.refs.retain(|r| r.name != "bugfix/ui");
    ts.host.pending_containing.clear();
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(no_bugfix.clone()),
        epoch: 2,
    });
    let pending_job = ts
        .host
        .pending_containing
        .pop()
        .expect("re-walk scheduled for surviving commit");
    let screen = screen_text(&ts.render(140, 40)).join("\n");
    let not_on_branch = ts
        .state()
        .i18n
        .t("view.log_details.not_on_branch")
        .to_string();
    assert!(screen.contains(&not_on_branch), "{screen}");
    let refreshed_names = pending_job.run().unwrap();
    ts.deliver_ui_async(crate::app::UiAsyncEvent::ContainingBranches {
        oid: pending_job.oid,
        token: pending_job.token,
        names: refreshed_names,
    });

    // 2. Dropped commit viewed via CompareWithLocal clears stale `containing`.
    let mut dropped_b1 = no_bugfix;
    dropped_b1.commits = Arc::new(
        dropped_b1
            .commits
            .iter()
            .filter(|c| c.oid != oid(B1))
            .cloned()
            .collect(),
    );
    ts.state_mut().log.details.compare_override = Some(DetailsKey::compare_with_local(oid(B1)));
    ts.state_mut().log.details.containing = Some((oid(B1), vec!["bugfix/ui".into()]));
    let cmp_key = DetailsKey::compare_with_local(oid(B1));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(cmp_key, vec![]),
        epoch: 3,
    });
    ts.host.pending_containing.clear();
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(dropped_b1),
        epoch: 3,
    });
    assert!(ts.host.pending_containing.is_empty());
    assert_eq!(
        ts.state().log.details.containing,
        Some((oid(B1), Vec::new()))
    );

    let screen = screen_text(&ts.render(140, 40)).join("\n");
    assert!(screen.contains(&not_on_branch), "{screen}");
}

#[test]
fn large_graph_rebuild_offloads_off_thread_and_drops_stale_epochs() {
    use crate::graph::state::ASYNC_GRAPH_THRESHOLD;

    let count = ASYNC_GRAPH_THRESHOLD;
    let oid_u = |n: usize| {
        let mut bytes = [0u8; 20];
        bytes[..8].copy_from_slice(&(n as u64).to_le_bytes());
        Oid::from_bytes(bytes)
    };
    let mut commits = Vec::with_capacity(count);
    for i in 0..count {
        let parents = if i + 1 < count {
            vec![oid_u(i + 1)]
        } else {
            vec![]
        };
        commits.push(CommitSummary {
            oid: oid_u(i),
            parents,
            author_name: "Alice".into(),
            author_email: "alice@x.io".into(),
            timestamp: (count - i) as i64,
            author_timestamp: (count - i) as i64,
            subject: if i == 42 {
                "target needle".into()
            } else {
                format!("commit {i}")
            },
            body: String::new(),
        });
    }
    let snap = Arc::new(RepoSnapshot {
        repo_name: "large".into(),
        head_branch: Some("main".into()),
        head_oid: Some(oid_u(0)),
        refs: vec![RefInfo {
            name: "main".into(),
            full_name: "refs/heads/main".into(),
            target_oid: oid_u(0),
            kind: RefKind::LocalBranch,
            upstream: None,
            ahead_behind: None,
            is_head: true,
        }],
        commits: commits.into(),
        ..Default::default()
    });

    let mut ts = TestSession::with_config(".".into(), crate::config::AppConfig::default());
    ts.state_mut().async_graph_enabled = true;
    ts.host.defer_async_jobs = true;

    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::clone(&snap),
        epoch: 1,
    });
    // UI thread did NOT synchronously build the 2000+ commit graph.
    assert!(ts.state().log.graph.cached.is_none());
    assert!(ts.state().log.graph.rebuild_in_progress);
    let job = ts
        .host
        .pending_graph_rebuilds
        .pop()
        .expect("large snapshot offload emits RebuildLogGraph");
    let rebuilt = job.run().expect("valid token builds graph");
    ts.deliver_ui_async(crate::app::UiAsyncEvent::LogGraphRebuilt(Box::new(rebuilt)));
    assert!(!ts.state().log.graph.rebuild_in_progress);
    assert_eq!(ts.state().log.graph.visible_count(), count);

    // Trigger a text filter edit; a newer filter supersedes the first job.
    ts.dispatch(Action::FocusFilterText);
    ts.dispatch(Action::FilterTextInput('x'));
    ts.dispatch(Action::FilterTextDone);
    let job1 = ts
        .host
        .pending_graph_rebuilds
        .pop()
        .expect("first filter job");

    ts.dispatch(Action::FilterTextClear);
    ts.dispatch(Action::FocusFilterText);
    for c in "needle".chars() {
        ts.dispatch(Action::FilterTextInput(c));
    }
    ts.dispatch(Action::FilterTextDone);
    let job2 = ts
        .host
        .pending_graph_rebuilds
        .pop()
        .expect("second filter job");

    // Stale job1 cancels itself without wasting CPU or overwriting state.
    assert!(job1.run().is_none(), "superseded graph job must cancel");
    let rebuilt2 = job2.run().expect("latest graph job completes");
    ts.deliver_ui_async(crate::app::UiAsyncEvent::LogGraphRebuilt(Box::new(
        rebuilt2,
    )));
    assert_eq!(ts.state().log.graph.visible_count(), 1);

    // Reloading a large snapshot defers ComputeContainingBranches until the
    // matching async LogGraphRebuilt lands so stale permanent graphs cannot
    // poison `containing_cache`.
    ts.dispatch(Action::FilterTextClear);
    let clear_job = ts.host.pending_graph_rebuilds.pop().unwrap();
    let clear_rebuilt = clear_job.run().unwrap();
    ts.deliver_ui_async(crate::app::UiAsyncEvent::LogGraphRebuilt(Box::new(
        clear_rebuilt,
    )));
    ts.dispatch(Action::SelectLogRow(0));
    ts.advance_by(Duration::from_millis(35));
    let c_job = ts
        .host
        .pending_containing
        .pop()
        .expect("initial containing job for large repo");
    assert_eq!(c_job.oid, oid_u(0));
    let c_names = c_job.run().unwrap();
    ts.deliver_ui_async(crate::app::UiAsyncEvent::ContainingBranches {
        oid: c_job.oid,
        token: c_job.token,
        names: c_names.clone(),
    });
    assert_eq!(
        ts.state().log.details.containing,
        Some((oid_u(0), c_names.clone()))
    );

    let mut snap2 = (*snap).clone();
    snap2.refs.push(RefInfo {
        name: "release".into(),
        full_name: "refs/heads/release".into(),
        target_oid: oid_u(0),
        kind: RefKind::LocalBranch,
        upstream: None,
        ahead_behind: None,
        is_head: false,
    });
    ts.host.pending_containing.clear();
    ts.host.pending_graph_rebuilds.clear();
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(snap2),
        epoch: 2,
    });
    assert!(
        ts.host.pending_containing.is_empty(),
        "must not compute containing branches against stale graph while RebuildLogGraph is in flight"
    );
    assert_eq!(ts.state().log.details.containing, Some((oid_u(0), c_names)));
    let rebuild2 = ts
        .host
        .pending_graph_rebuilds
        .pop()
        .expect("rebuild job for updated snapshot");
    let rebuilt_snap2 = rebuild2.run().unwrap();
    ts.deliver_ui_async(crate::app::UiAsyncEvent::LogGraphRebuilt(Box::new(
        rebuilt_snap2,
    )));
    let refreshed_c_job = ts
        .host
        .pending_containing
        .pop()
        .expect("containing job runs once matching graph is installed");
    let refreshed_names = refreshed_c_job.run().unwrap();
    assert!(refreshed_names.iter().any(|n| n == "release"));
    ts.deliver_ui_async(crate::app::UiAsyncEvent::ContainingBranches {
        oid: refreshed_c_job.oid,
        token: refreshed_c_job.token,
        names: refreshed_names.clone(),
    });
    assert_eq!(
        ts.state().log.details.containing,
        Some((oid_u(0), refreshed_names))
    );
}

#[test]
fn ahead_behind_backfill_updates_branches_without_rebuilding_graph() {
    let mut ts = fixture_session();
    let _ = ts.render(140, 40);
    let ptr_before = Arc::as_ptr(&ts.state().log.graph.cached.as_ref().unwrap().permanent);

    let repo_epoch = ts
        .state()
        .request_slots
        .latest(jbgit_core::RequestSlotId::RepoSnapshot);
    ts.deliver_engine_event(EngineEvent::RefAheadBehindBackfilled {
        epoch: repo_epoch,
        updates: vec![("refs/heads/bugfix/ui".to_string(), (3, 2))],
    });
    let ptr_after = Arc::as_ptr(&ts.state().log.graph.cached.as_ref().unwrap().permanent);
    assert_eq!(ptr_before, ptr_after, "backfill must not rebuild graph");

    let node = ts
        .state()
        .log
        .branches
        .model
        .nodes
        .iter()
        .find(|n| n.key == "refs/heads/bugfix/ui")
        .expect("bugfix/ui branch node");
    assert_eq!(node.ahead_behind, Some((3, 2)));

    // Stale epoch backfill is ignored.
    ts.deliver_engine_event(EngineEvent::RefAheadBehindBackfilled {
        epoch: repo_epoch.wrapping_add(99),
        updates: vec![("refs/heads/bugfix/ui".to_string(), (99, 99))],
    });
    let node = ts
        .state()
        .log
        .branches
        .model
        .nodes
        .iter()
        .find(|n| n.key == "refs/heads/bugfix/ui")
        .unwrap();
    assert_eq!(node.ahead_behind, Some((3, 2)));
    let popup = crate::branches_popup::build_popup_rows(ts.state(), "bugfix/ui");
    assert!(popup.iter().any(|row| matches!(
        row, crate::branches_popup::PopupRow::Branch(b)
            if b.full_ref == "refs/heads/bugfix/ui" && b.ahead_behind == Some((3, 2))
    )));
}

#[test]
fn switching_commits_auto_selects_first_file_for_diff_preview_across_log_stash_and_reflog() {
    let mut ts = fixture_session();
    // Open Diff preview right at the start (normal nested Details dock).
    ts.dispatch(Action::ToggleDiffPreview);
    assert!(ts.state().log.details.diff_preview);

    // 1. Cold cache arrival for commit 0 with nested directory selects first file row automatically.
    let key0 = DetailsKey::single(oid(M));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(
            key0,
            vec![
                change("src/nested/alpha.rs", FileStatusKind::Modified),
                change("src/nested/beta.rs", FileStatusKind::Added),
            ],
        ),
        epoch: ts
            .state()
            .request_slots
            .latest(jbgit_core::RequestSlotId::LogCommitDetails)
            .max(1),
    });
    assert_eq!(
        ts.state()
            .log
            .details
            .selected_change(&ts.state().diff_caches)
            .map(|c| c.path.as_str()),
        Some("src/nested/alpha.rs"),
        "cold commit details load must land on first file row, not directory"
    );

    // 2. Switch to commit 1 (cold cache) -> stays pending until CommitDetailsLoaded -> selects first file.
    ts.dispatch(Action::SelectLogRow(1));
    let row1_oid = ts
        .state()
        .log
        .graph
        .selected_oids(ts.state().repo_snapshot.as_ref())[0];
    let key1 = DetailsKey::single(row1_oid);
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(
            key1,
            vec![change("crates/core/lib.rs", FileStatusKind::Modified)],
        ),
        epoch: ts
            .state()
            .request_slots
            .latest(jbgit_core::RequestSlotId::LogCommitDetails)
            .max(1),
    });
    assert_eq!(
        ts.state()
            .log
            .details
            .selected_change(&ts.state().diff_caches)
            .map(|c| c.path.as_str()),
        Some("crates/core/lib.rs")
    );

    // 3. Switching back to commit 0 (hot cache hit) selects first file synchronously!
    ts.dispatch(Action::SelectLogRow(0));
    assert_eq!(
        ts.state()
            .log
            .details
            .selected_change(&ts.state().diff_caches)
            .map(|c| c.path.as_str()),
        Some("src/nested/alpha.rs"),
        "hot cache switch must also land on first file row immediately"
    );

    // 4. Manual selection onto directory row 0 is NOT overridden by reconcile/render.
    ts.dispatch(Action::ChangesSelect(ChangesHost::Log, 0));
    let _ = ts.render(140, 40);
    assert_eq!(ts.state().log.details.changes.selected, 0);
    assert!(
        ts.state()
            .log
            .details
            .selected_change(&ts.state().diff_caches)
            .is_none()
    );

    // 5. Reflog auto-selects first file and allows moving down to final grouped row without clamping bug.
    let reflog_oid = oid(M);
    ts.dispatch(Action::OpenReflog("HEAD".into()));
    ts.deliver_engine_event(EngineEvent::ReflogLoaded {
        bundle: Arc::new(jbgit_core::ReflogBundle {
            key: jbgit_core::ReflogKey::for_ref("HEAD"),
            entries: vec![jbgit_core::ReflogEntry {
                oid: reflog_oid,
                selector: "HEAD@{0}".into(),
                action: jbgit_core::ReflogActionKind::Commit,
                message: "commit: tip".into(),
                timestamp: 100,
                author: "Alice".into(),
            }],
            has_more: false,
        }),
        epoch: ts
            .state()
            .request_slots
            .latest(jbgit_core::RequestSlotId::Reflog)
            .max(1),
    });
    assert_eq!(
        ts.state()
            .modal_stack
            .reflog()
            .and_then(|rf| rf.selected_change(&ts.state().diff_caches))
            .map(|c| c.path.as_str()),
        Some("src/nested/alpha.rs")
    );
    // Row 0=`src/nested`, 1=`alpha.rs`, 2=`beta.rs` (index 2 > changes.len() - 1 == 1).
    ts.dispatch(Action::ReflogChangesSelect(2));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::ReflogCommitDetails,
        bundle: bundle_for(
            DetailsKey::single(reflog_oid),
            vec![
                change("src/nested/alpha.rs", FileStatusKind::Modified),
                change("src/nested/beta.rs", FileStatusKind::Added),
            ],
        ),
        epoch: ts
            .state()
            .request_slots
            .latest(jbgit_core::RequestSlotId::ReflogCommitDetails)
            .max(1),
    });
    assert_eq!(
        ts.state().modal_stack.reflog().unwrap().changes.selected,
        2,
        "Reflog clamp must use change_rows().len(), not flat bundle.changes.len()"
    );
    ts.dispatch(Action::CloseReflog);

    // 6. [3 Stash] also auto-selects first file row on CommitDetailsLoaded.
    let mut stash_snap = (*ts.state().repo_snapshot.as_ref().unwrap().clone()).clone();
    stash_snap.stashes.push(jbgit_core::StashEntry {
        index: 0,
        oid: oid(A1),
        message: "WIP on main".into(),
        timestamp: 70,
    });
    let mut sts = TestSession::with_snapshot(stash_snap);
    sts.dispatch(Action::SwitchTab(jbgit_core::WorkspaceTab::Stash));
    sts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::StashCommitDetails,
        bundle: bundle_for(
            DetailsKey::single(oid(A1)),
            vec![change("nested/dir/stash.rs", FileStatusKind::Modified)],
        ),
        epoch: sts
            .state()
            .request_slots
            .latest(jbgit_core::RequestSlotId::StashCommitDetails)
            .max(1),
    });
    assert_eq!(
        sts.state()
            .stash
            .changes()
            .selected_change(&sts.state().diff_caches)
            .map(|c| c.path.as_str()),
        Some("nested/dir/stash.rs")
    );
}

#[test]
fn zoom_diff_from_dir_row_collapsed_dir_across_commit_and_pending_path_miss_fallback() {
    let mut ts = fixture_session();
    let key0 = DetailsKey::single(oid(M));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(
            key0,
            vec![
                change("src/nested/alpha.rs", FileStatusKind::Modified),
                change("src/other/gamma.rs", FileStatusKind::Modified),
            ],
        ),
        epoch: ts
            .state()
            .request_slots
            .latest(jbgit_core::RequestSlotId::LogCommitDetails)
            .max(1),
    });

    // Manually move to directory row 0 and collapse it, then press `z` (ZoomDiff(true)).
    ts.dispatch(Action::ChangesSelect(ChangesHost::Log, 0));
    ts.dispatch(Action::ChangesExpand(ChangesHost::Log, false));
    assert!(
        ts.state()
            .log
            .details
            .selected_change(&ts.state().diff_caches)
            .is_none()
    );

    ts.dispatch(Action::ZoomDiff(true));
    assert!(
        ts.state().log.details.diff.zoomed,
        "ZoomDiff(true) on a directory row must advance to first file and enter zoom"
    );
    assert_eq!(
        ts.state()
            .log
            .details
            .selected_change(&ts.state().diff_caches)
            .map(|c| c.path.as_str()),
        Some("src/nested/alpha.rs")
    );
    ts.dispatch(Action::ZoomDiff(false));

    // Collapse `src` on commit 0, then switch to commit 1 that also only touches `src/*`.
    // `set_key` must clear collapsed dirs so commit 1 lands on its first file instead of dir row 0.
    ts.dispatch(Action::ChangesSelect(ChangesHost::Log, 0));
    ts.dispatch(Action::ChangesExpand(ChangesHost::Log, false));
    assert!(ts.state().log.details.changes.collapsed.contains("src"));

    ts.dispatch(Action::SelectLogRow(1));
    let row1_oid = ts
        .state()
        .log
        .graph
        .selected_oids(ts.state().repo_snapshot.as_ref())[0];
    let key1 = DetailsKey::single(row1_oid);
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: bundle_for(
            key1,
            vec![change("src/other/beta.rs", FileStatusKind::Added)],
        ),
        epoch: ts
            .state()
            .request_slots
            .latest(jbgit_core::RequestSlotId::LogCommitDetails)
            .max(1),
    });
    assert!(
        !ts.state().log.details.changes.collapsed.contains("src"),
        "switching commits must clear stale collapsed dirs"
    );
    assert_eq!(
        ts.state()
            .log
            .details
            .selected_change(&ts.state().diff_caches)
            .map(|c| c.path.as_str()),
        Some("src/other/beta.rs")
    );

    // When `pending_select_path` misses on `select_path`, `pending_select_first_file`
    // must remain armed so the first file is still auto-selected.
    let mut tree = crate::diff_session::ChangesTreeSession::default();
    let mut store = crate::diff_session::DiffCacheStore::new();
    let miss_key = DetailsKey::single(oid(M));
    store.insert_details(bundle_for(
        miss_key.clone(),
        vec![change("sub/file.rs", FileStatusKind::Modified)],
    ));
    tree.set_key(Some(miss_key), &store, false);
    assert!(!tree.select_path("nonexistent/file.rs", &store));
    assert!(tree.try_select_first_file(&store));
    assert_eq!(
        tree.selected_change(&store).map(|c| c.path.as_str()),
        Some("sub/file.rs")
    );
}

#[test]
fn log_focus_skips_hidden_right_panes_when_only_the_graph_fits() {
    let mut ts = fixture_session();
    ts.render(142, 30);
    ts.dispatch(Action::FocusPane(PaneId::LogChangesTree));
    let commit = selected_oid(&ts);
    ts.render(44, 24);
    assert!(
        ts.state()
            .hit_registry
            .find(|target| {
                matches!(
                    target,
                    HitTarget::Pane(PaneId::LogChangesTree | PaneId::LogDetailsDiff)
                )
            })
            .is_none()
    );
    assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);
    ts.send_key(KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);
    ts.send_key(KeyCode::Down, KeyModifiers::NONE);
    assert_ne!(selected_oid(&ts), commit);
    ts.render(142, 30);
    ts.send_key(KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
}

#[test]
fn changes_focus_hint_is_muted_until_hovered() {
    let mut ts = fixture_session();
    ts.dispatch(Action::FocusPane(PaneId::LogCommitTable));
    let buf = ts.render(142, 30);
    let hint = ts.region_of(|t| matches!(t, HitTarget::LogChangesHint));
    let cell = (hint.x + 1, hint.y);
    assert_eq!(buf[cell].fg, ts.state().theme.fg_muted);

    ts.send_mouse(MouseEventKind::Moved, cell.0, cell.1);
    let buf = ts.render(142, 30);
    assert_eq!(buf[cell].fg, ts.state().theme.fg_accent_link);
    assert!(
        buf[cell]
            .modifier
            .contains(ratatui::style::Modifier::UNDERLINED)
    );
}

#[test]
fn commit_menu_ref_icons_follow_glyph_mode() {
    use crate::theme::GlyphMode;

    let mut ts = fixture_session();
    for mode in [GlyphMode::Unicode, GlyphMode::NerdFont] {
        ts.state_mut().glyph_mode = mode;
        let items = crate::menus::log_commit_menu_items(ts.state());
        let main = items
            .iter()
            .find(|i| i.label == "Branch 'main'")
            .expect("ref submenu for main");
        assert_eq!(main.icon, Some(mode.symbols().local_branch), "{mode:?}");
    }
}
