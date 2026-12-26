use std::collections::VecDeque;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use chrono::Local;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
use futures::StreamExt;
use jbgit_core::{
    AmendCommitPreview, CommitSummary, ConsoleLine, ConsoleStream, DiffContext, DiffHunk, DiffLine,
    DiffLineKind, FileChange, FileDiff, FileDiffKey, FileStatusKind, GitConsoleEntry, Oid, PaneId,
    RefInfo, RefKind, RefreshScope, RepoSnapshot, RepositoryState, SplitAxis, SplitterId,
    StageEntry, StageStatusSnapshot, StageTreeRowKind, StashEntry, WorkspaceTab,
};
use jbgit_engine::{
    CommitOutcome, EngineEvent, StageDiffKey, StageDiffSide, TaskRequest, ThreeDocStageDiff,
};
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use crate::app::{Action, AppState, ContextMenuEntryKind, ContextMenuItem, Effect, ModalLayer};
use crate::external_editor::{
    handle_external_editor_effects_with, is_external_editor_disabled_val,
    resolve_editor_command_with, split_editor_command,
};
use crate::views::truncate_to_width;

use super::TestSession;

#[test]
fn test_backend_render_tiny_and_normal_no_panic() {
    let mut ts = TestSession::with_snapshot(super::snapshot());
    for (w, h) in [(10, 4), (45, 12), (59, 15), (120, 40)] {
        let _ = ts.render(w, h);
    }
}

#[test]
fn tab_switch_and_focus_ring_and_splitter_drag() {
    let mut ts = TestSession::with_snapshot(super::snapshot());
    let _ = ts.render(120, 40);

    for (ch, expected) in [
        ('1', WorkspaceTab::Commit),
        ('2', WorkspaceTab::Log),
        ('3', WorkspaceTab::Stash),
        ('4', WorkspaceTab::Console),
    ] {
        ts.send_key(KeyCode::Char(ch), KeyModifiers::NONE);
        assert_eq!(ts.state().active_tab, expected);
    }

    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);
    ts.dispatch(Action::CycleFocus { reverse: false });
    assert_eq!(ts.state().focused_pane, PaneId::LogChangesTree);
    ts.dispatch(Action::CycleFocus { reverse: false });
    assert_eq!(ts.state().focused_pane, PaneId::LogDetailsDiff);
    ts.dispatch(Action::CycleFocus { reverse: false });
    assert_eq!(ts.state().focused_pane, PaneId::LogBranchesTree);

    let _ = ts.render(120, 40);
    let (_, container) = ts
        .state()
        .splitter_containers
        .get(&SplitterId::LogLeftHorizontal)
        .copied()
        .unwrap();
    let initial_ratio = ts.state().splitters.ratio(SplitterId::LogLeftHorizontal);
    let split = ts.state().splitters.split(
        container,
        SplitterId::LogLeftHorizontal,
        SplitAxis::Horizontal,
    );
    let div_x = split.divider.x;
    let div_y = split.divider.y + 2;

    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), div_x, div_y);
    assert!(ts.state().drag_state.is_some());

    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), div_x + 12, div_y);
    let dragged_ratio = ts.state().splitters.ratio(SplitterId::LogLeftHorizontal);
    assert!(dragged_ratio > initial_ratio);

    ts.send_mouse(MouseEventKind::Up(MouseButton::Left), div_x + 12, div_y);
    assert!(ts.state().drag_state.is_none());

    let _ = ts.render(120, 40);
    let split2 = ts.state().splitters.split(
        container,
        SplitterId::LogLeftHorizontal,
        SplitAxis::Horizontal,
    );
    let dx2 = split2.divider.x;
    for _ in 0..2 {
        ts.send_mouse(MouseEventKind::Down(MouseButton::Left), dx2, div_y);
    }
    let reset_ratio = ts.state().splitters.ratio(SplitterId::LogLeftHorizontal);
    assert!((reset_ratio - initial_ratio).abs() < 0.001);
    let _ = Rect::ZERO;
}

#[test]
fn mouse_wheel_routes_to_hovered_pane_and_right_click_preselects() {
    let oid1 = Oid::from_bytes([1u8; 20]);
    let oid2 = Oid::from_bytes([2u8; 20]);
    let snap = RepoSnapshot {
        repo_name: "demo".into(),
        workdir: ".".into(),
        git_dir: ".git".into(),
        common_dir: ".git".into(),
        state: RepositoryState::Clean,
        is_unborn_head: false,
        user_name: None,
        user_email: None,
        recent_branches: vec![],
        stashes: vec![],
        ongoing_onto: None,
        bisect: None,
        remotes: Vec::new(),
        worktrees: Vec::new(),
        submodules: Vec::new(),
        has_lfs: false,
        is_shallow: false,
        loaded_limit: 0,
        has_more_commits: false,
        head_branch: Some("main".into()),
        head_oid: Some(oid1),
        refs: vec![],
        commits: vec![
            CommitSummary {
                oid: oid1,
                parents: vec![],
                author_name: "Alice".into(),
                author_email: "a@b.c".into(),
                timestamp: 0,
                subject: "first".into(),
                author_timestamp: 0,
                body: String::new(),
            },
            CommitSummary {
                oid: oid2,
                parents: vec![oid1],
                author_name: "Bob".into(),
                author_email: "b@c.d".into(),
                timestamp: 1,
                subject: "second".into(),
                author_timestamp: 0,
                body: String::new(),
            },
        ]
        .into(),
    };
    let mut ts = TestSession::with_snapshot(snap);
    ts.state_mut().console.push_started(GitConsoleEntry {
        id: 1,
        started_at: Local::now(),
        duration_ms: Some(5),
        command_line: "git status".into(),
        output_lines: (0..20)
            .map(|i| ConsoleLine {
                stream: ConsoleStream::Stdout,
                text: format!("short line {i}"),
            })
            .collect(),
        exit_code: Some(0),
    });

    ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    assert_eq!(ts.state().focused_pane, PaneId::ConsoleCommandList);
    let _ = ts.render(120, 40);
    ts.send_mouse(MouseEventKind::ScrollDown, 90, 10);
    assert_eq!(ts.state().console.output_scroll(), 0);

    ts.state_mut().console.entries_mut_for_test()[0].output_lines = (0..60)
        .map(|i| ConsoleLine {
            stream: ConsoleStream::Stdout,
            text: format!("line {i}"),
        })
        .collect();
    let _ = ts.render(120, 40);
    ts.send_mouse(MouseEventKind::ScrollDown, 90, 10);
    assert!(ts.state().console.output_scroll() > 0);
    assert_eq!(ts.state().focused_pane, PaneId::ConsoleCommandList);

    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    let _ = ts.render(120, 40);
    assert_eq!(ts.state().log.graph.selected_idx, 0);

    ts.send_mouse(MouseEventKind::Down(MouseButton::Right), 40, 5);
    assert_eq!(ts.state().log.graph.selected_idx, 1);
    assert_eq!(ts.state().modal_stack.len(), 1);

    let _ = ts.render(120, 40);
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), 5, 3);
    assert!(ts.state().modal_stack.is_empty());
    assert_eq!(ts.state().log.graph.selected_idx, 1);
}

#[test]
fn stale_epoch_events_are_silently_dropped_on_ui_arrival() {
    let mut ts = TestSession::new(super::test_state(".".into()));
    ts.state_mut()
        .request_slots
        .note_dispatched(jbgit_core::RequestSlotId::RepoSnapshot, 5);
    ts.state_mut()
        .request_slots
        .note_dispatched(jbgit_core::RequestSlotId::StageStatus, 4);

    let stale_snap = Arc::new(RepoSnapshot {
        repo_name: "stale".into(),
        workdir: ".".into(),
        git_dir: ".git".into(),
        common_dir: ".git".into(),
        state: RepositoryState::Clean,
        is_unborn_head: true,
        user_name: None,
        user_email: None,
        recent_branches: vec![],
        stashes: vec![],
        ongoing_onto: None,
        bisect: None,
        remotes: Vec::new(),
        worktrees: Vec::new(),
        submodules: Vec::new(),
        has_lfs: false,
        is_shallow: false,
        loaded_limit: 0,
        has_more_commits: false,
        head_branch: Some("old".into()),
        head_oid: None,
        refs: vec![],
        commits: Default::default(),
    });
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: stale_snap,
        epoch: 3,
    });
    assert!(ts.state().repo_snapshot.is_none());

    let fresh_snap = Arc::new(RepoSnapshot {
        repo_name: "fresh".into(),
        workdir: ".".into(),
        git_dir: ".git".into(),
        common_dir: ".git".into(),
        state: RepositoryState::Clean,
        is_unborn_head: false,
        user_name: None,
        user_email: None,
        recent_branches: vec![],
        stashes: vec![],
        ongoing_onto: None,
        bisect: None,
        remotes: Vec::new(),
        worktrees: Vec::new(),
        submodules: Vec::new(),
        has_lfs: false,
        is_shallow: false,
        loaded_limit: 0,
        has_more_commits: false,
        head_branch: Some("main".into()),
        head_oid: Some(Oid::ZERO),
        refs: vec![],
        commits: Default::default(),
    });
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: fresh_snap,
        epoch: 5,
    });
    assert_eq!(
        ts.state()
            .repo_snapshot
            .as_ref()
            .map(|s| s.repo_name.as_str()),
        Some("fresh")
    );

    let stale_stage = Arc::new(StageStatusSnapshot {
        unstaged: vec![StageEntry {
            path: "stale.rs".into(),
            old_path: None,
            kind: FileStatusKind::Modified,
        }],
        ..Default::default()
    });
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: stale_stage,
        epoch: 2,
    });
    assert!(ts.state().stage_workbench.status().is_none());
}

#[test]
fn cjk_truncate_respects_display_width() {
    let s = "修复中文提交信息对齐问题";
    for max_w in 0..=12 {
        let out = truncate_to_width(s, max_w);
        assert!(
            out.width() <= max_w,
            "truncated '{out}' width {} exceeded {max_w}",
            out.width()
        );
    }
    assert_eq!(truncate_to_width(s, 5), "修复…");
}

#[test]
fn context_menu_cascading_submenu_mnemonics_hover_and_no_stacking() {
    let mut ts = TestSession::new(super::test_state(".".into()));
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot {
            unstaged: vec![
                StageEntry {
                    path: "a.rs".into(),
                    old_path: None,
                    kind: FileStatusKind::Modified,
                },
                StageEntry {
                    path: "b.rs".into(),
                    old_path: None,
                    kind: FileStatusKind::Modified,
                },
            ],
            ..Default::default()
        }),
        epoch: 1,
    });
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    let _ = ts.render(120, 40);

    ts.send_mouse(MouseEventKind::Down(MouseButton::Right), 10, 6);
    assert_eq!(ts.state().stage_workbench.selected_idx(), 2);
    assert_eq!(ts.state().modal_stack.len(), 1);

    let _ = ts.render(120, 40);
    ts.send_mouse(MouseEventKind::Moved, 14, 8);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ContextMenu { selected: 1, .. })
    ));

    let _ = ts.take_requests();
    ts.send_mouse(MouseEventKind::Down(MouseButton::Right), 14, 8);
    assert!(ts.take_requests().is_empty());
    assert_eq!(ts.state().modal_stack.len(), 1);

    ts.send_key(KeyCode::Char('p'), KeyModifiers::NONE);
    assert_eq!(ts.state().modal_stack.len(), 2);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ContextMenu { depth: 1, .. })
    ));

    ts.send_key(KeyCode::Char('s'), KeyModifiers::NONE);
    assert!(ts.state().modal_stack.is_empty());
    assert_eq!(ts.take_requests().len(), 1);
    let _ = (
        ContextMenuEntryKind::Submenu(vec![]),
        ContextMenuItem::run("x", None, None, vec![Action::RefreshAll]),
    );
}

#[test]
fn index_lock_retry_replays_blocked_cli_command() {
    let mut ts = TestSession::new(super::test_state(".".into()));
    ts.deliver_engine_event(EngineEvent::IndexLockDetected {
        lock_path: ".git/index.lock".into(),
        message: "Unable to create '.git/index.lock': File exists.".into(),
        retry_args: vec!["add".into(), "--pathspec-from-file=-".into()],
        retry_stdin: Some(b"src/lib.rs\0".to_vec()),
        retry_env: vec![
            ("GIT_EDITOR".into(), ":".into()),
            ("GIT_SEQUENCE_EDITOR".into(), "true".into()),
        ],
        retry_is_read_only: false,
        retry_refresh_after: RefreshScope::StageStatus,
    });
    assert_eq!(ts.state().modal_stack.len(), 1);
    let _ = ts.take_requests();

    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(ts.state().modal_stack.is_empty());
    let reqs = ts.take_requests();
    assert_eq!(reqs.len(), 1);
    match &reqs[0].0 {
        TaskRequest::RunGitCli {
            args,
            stdin_payload,
            env,
            is_read_only,
            refresh_after,
            ..
        } => {
            assert_eq!(
                args,
                &vec!["add".to_string(), "--pathspec-from-file=-".to_string()]
            );
            assert_eq!(stdin_payload.as_deref(), Some(b"src/lib.rs\0".as_slice()));
            assert_eq!(
                env,
                &vec![
                    ("GIT_EDITOR".to_string(), ":".to_string()),
                    ("GIT_SEQUENCE_EDITOR".to_string(), "true".to_string()),
                ]
            );
            assert!(!is_read_only);
            assert_eq!(*refresh_after, RefreshScope::StageStatus);
        }
        other => panic!("expected RunGitCli retry request, got {other:?}"),
    }
}

#[test]
fn detached_head_and_overflow_hover_tooltips_and_overflow_clicks() {
    let oid = Oid::from_bytes([7u8; 20]);
    let snap = RepoSnapshot {
        repo_name: "demo".into(),
        workdir: ".".into(),
        git_dir: ".git".into(),
        common_dir: ".git".into(),
        state: RepositoryState::Clean,
        is_unborn_head: false,
        user_name: None,
        user_email: None,
        recent_branches: vec![],
        stashes: vec![],
        ongoing_onto: None,
        bisect: None,
        remotes: Vec::new(),
        worktrees: Vec::new(),
        submodules: Vec::new(),
        has_lfs: false,
        is_shallow: false,
        loaded_limit: 0,
        has_more_commits: false,
        head_branch: None,
        head_oid: Some(oid),
        refs: vec![
            RefInfo {
                name: "alpha".into(),
                full_name: "refs/heads/alpha".into(),
                target_oid: oid,
                kind: RefKind::LocalBranch,
                upstream: None,
                ahead_behind: None,
                is_head: false,
            },
            RefInfo {
                name: "beta".into(),
                full_name: "refs/heads/beta".into(),
                target_oid: oid,
                kind: RefKind::LocalBranch,
                upstream: None,
                ahead_behind: None,
                is_head: false,
            },
            RefInfo {
                name: "gamma".into(),
                full_name: "refs/heads/gamma".into(),
                target_oid: oid,
                kind: RefKind::LocalBranch,
                upstream: None,
                ahead_behind: None,
                is_head: false,
            },
            RefInfo {
                name: "v1.0.0".into(),
                full_name: "refs/tags/v1.0.0".into(),
                target_oid: oid,
                kind: RefKind::Tag,
                upstream: None,
                ahead_behind: None,
                is_head: false,
            },
            RefInfo {
                name: "v1.0.1".into(),
                full_name: "refs/tags/v1.0.1".into(),
                target_oid: oid,
                kind: RefKind::Tag,
                upstream: None,
                ahead_behind: None,
                is_head: false,
            },
        ],
        commits: vec![CommitSummary {
            oid,
            parents: vec![],
            author_name: "Alice".into(),
            author_email: "a@b.c".into(),
            timestamp: 0,
            subject: "detached commit with many refs".into(),
            author_timestamp: 0,
            body: String::new(),
        }]
        .into(),
    };
    let mut ts = TestSession::with_snapshot(snap);
    let buf = ts.render(100, 24);
    let row_line = super::row_text(&buf, 4);
    let col_of = |needle: &str| {
        let byte_idx = row_line.find(needle).unwrap();
        row_line[..byte_idx].width() as u16
    };
    let head_x = col_of("HEAD");
    let plus_x = col_of("+");

    ts.send_mouse(MouseEventKind::Moved, head_x, 4);
    let buf = ts.render(100, 24);
    let full_text = super::screen_text(&buf);
    assert!(full_text.contains("Detached HEAD"), "{full_text}");

    ts.send_mouse(MouseEventKind::Moved, plus_x, 4);
    let buf = ts.render(100, 24);
    let full_text = super::screen_text(&buf);
    assert!(full_text.contains("All Commit References"), "{full_text}");
    assert!(full_text.contains("v1.0.1"), "{full_text}");

    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), plus_x, 4);
    assert!(ts.state().modal_stack.is_empty());

    ts.send_mouse(MouseEventKind::Down(MouseButton::Right), plus_x, 4);
    assert_eq!(ts.state().modal_stack.len(), 1);
}

#[test]
fn long_edge_arrow_hover_click_jump_center_and_alt_left_return() {
    let oid_n = |n: u64| {
        let mut bytes = [0u8; 20];
        bytes[..8].copy_from_slice(&n.to_le_bytes());
        Oid::from_bytes(bytes)
    };

    let mut commits = Vec::new();
    for i in 0..=41u64 {
        let parents = if i == 0 {
            vec![oid_n(1), oid_n(41)]
        } else if i < 41 {
            vec![oid_n(i + 1)]
        } else {
            vec![]
        };
        commits.push(CommitSummary {
            oid: oid_n(i),
            parents,
            author_name: "Alice".into(),
            author_email: "a@b.c".into(),
            timestamp: (1000 - i) as i64,
            subject: format!("commit {i}"),
            author_timestamp: 0,
            body: String::new(),
        });
    }

    let snap = RepoSnapshot {
        repo_name: "demo".into(),
        workdir: ".".into(),
        git_dir: ".git".into(),
        common_dir: ".git".into(),
        state: RepositoryState::Clean,
        is_unborn_head: false,
        user_name: None,
        user_email: None,
        recent_branches: vec![],
        stashes: vec![],
        ongoing_onto: None,
        bisect: None,
        remotes: Vec::new(),
        worktrees: Vec::new(),
        submodules: Vec::new(),
        has_lfs: false,
        is_shallow: false,
        loaded_limit: 0,
        has_more_commits: false,
        head_branch: Some("main".into()),
        head_oid: Some(oid_n(0)),
        refs: vec![RefInfo {
            name: "main".into(),
            full_name: "refs/heads/main".into(),
            target_oid: oid_n(0),
            kind: RefKind::LocalBranch,
            upstream: None,
            ahead_behind: None,
            is_head: true,
        }],
        commits: commits.into(),
    };
    let mut ts = TestSession::with_snapshot(snap);

    let buf = ts.render(120, 20);
    let row1 = super::row_text(&buf, 5);
    let arrow_byte = row1
        .find('▾')
        .expect("expected long-edge down arrow on row 1");
    let arrow_x = row1[..arrow_byte].width() as u16;

    ts.send_mouse(MouseEventKind::Moved, arrow_x, 5);
    let buf = ts.render(120, 20);
    let status_line = super::row_text(&buf, 19);
    assert!(status_line.contains(&oid_n(41).short()), "{status_line}");
    assert!(status_line.contains("commit 41"), "{status_line}");

    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), arrow_x, 5);
    assert_eq!(ts.state().log.graph.selected_idx, 41);
    assert!(ts.state().log.graph.scroll_offset > 0);

    ts.send_key(KeyCode::Left, KeyModifiers::ALT);
    assert_eq!(ts.state().log.graph.selected_idx, 0);
}

#[test]
fn stage_workbench_dual_presence_visual_select_and_amend_draft_restore() {
    let mut ts = TestSession::new(super::test_state(".".into()));
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot {
            staged: vec![StageEntry {
                path: "src/foo.rs".into(),
                old_path: None,
                kind: FileStatusKind::Added,
            }],
            unstaged: vec![StageEntry {
                path: "src/foo.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
            }],
            ..Default::default()
        }),
        epoch: 1,
    });
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::StageToggleGroupByDir);

    assert_eq!(ts.state().stage_workbench.rows().len(), 4);

    ts.dispatch(Action::SelectCommitStageRow(1));
    assert_eq!(
        ts.state()
            .stage_workbench
            .current_diff_key()
            .map(|k| k.side),
        Some(StageDiffSide::Staged)
    );

    ts.dispatch(Action::SelectCommitStageRow(3));
    assert_eq!(
        ts.state()
            .stage_workbench
            .current_diff_key()
            .map(|k| k.side),
        Some(StageDiffSide::Unstaged)
    );

    let vcs = b"fn a() {}\n";
    let staged = b"fn a() {}\nfn staged_line() {}\n";
    let local = b"fn a() {}\nfn staged_line() {}\nfn local_1() {}\nfn local_2() {}\n";
    let tracker = jbgit_core::StageLineTracker::new(vcs, staged, local);
    let (hunks, is_truncated) = tracker.build_interactive_hunks(false, DiffContext::Three, 20_000);
    let diff = Arc::new(ThreeDocStageDiff {
        key: StageDiffKey {
            path: "src/foo.rs".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        vcs_exists: true,
        staged_exists: true,
        local_exists: true,
        vcs_bytes: vcs.to_vec(),
        staged_bytes: staged.to_vec(),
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
    });
    let epoch = ts
        .state()
        .request_slots
        .latest(jbgit_core::RequestSlotId::StageFileDiff);
    ts.deliver_engine_event(EngineEvent::StageFileDiffLoaded { diff, epoch });

    ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    ts.dispatch(Action::StageDiffMoveCursor(3));
    ts.dispatch(Action::StageDiffToggleVisual);
    let _ = ts.take_requests();
    ts.dispatch(Action::StageDiffStageSelection);
    let reqs = ts.take_requests();
    match reqs.into_iter().find_map(|(r, _)| match r {
        TaskRequest::ApplyStageBuffer {
            new_staged_bytes, ..
        } => Some(new_staged_bytes),
        _ => None,
    }) {
        Some(new_staged_bytes) => {
            assert_eq!(
                new_staged_bytes,
                b"fn a() {}\nfn staged_line() {}\nfn local_1() {}\n"
            );
        }
        None => panic!("expected ApplyStageBuffer"),
    }

    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    ts.dispatch(Action::CommitEditorPaste("wip: my draft".into()));
    ts.deliver_engine_event(EngineEvent::AmendPreviewLoaded {
        preview: Some(AmendCommitPreview {
            short_sha: "a8f3d21".into(),
            message: "feat: previous commit".into(),
            files: vec![FileChange {
                path: "prev.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
                additions: 1,
                deletions: 1,
                is_binary: false,
                exists_in_workdir: true,
                old_oid: None,
                new_oid: None,
            }],
        }),
        epoch: 1,
    });

    ts.dispatch(Action::CommitToggleAmend);
    assert!(ts.state().stage_workbench.amend());
    assert_eq!(
        ts.state().stage_workbench.editor().text(),
        "feat: previous commit"
    );
    assert!(
        ts.state()
            .stage_workbench
            .rows()
            .iter()
            .any(|r| r.label.contains("Head Commit to Amend (a8f3d21)"))
    );

    let _ = ts.render(120, 40);

    ts.dispatch(Action::CommitToggleAmend);
    assert!(!ts.state().stage_workbench.amend());
    assert_eq!(ts.state().stage_workbench.editor().text(), "wip: my draft");
}

fn draft_test_session(tag: &str) -> (TestSession, PathBuf, PathBuf) {
    let mut ts = TestSession::new(super::test_state(".".into()));
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot::default()),
        epoch: 1,
    });
    let dir = std::env::temp_dir().join(format!(
        "jbgit-test-draft-debounce-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("jbgit-commit-draft");
    ts.state_mut().stage_workbench.load_draft(file.clone());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    (ts, dir, file)
}

#[test]
fn commit_draft_typing_is_debounced_then_written_in_background() {
    let (mut ts, dir, file) = draft_test_session("async");
    ts.type_str("feat: twenty chars!!");
    assert!(
        !file.exists(),
        "keystrokes must not write the draft synchronously"
    );
    assert!(ts.state().stage_workbench.draft_dirty());
    let due = ts
        .state()
        .stage_workbench
        .draft_save_deadline_for_test()
        .expect("debounce armed");
    assert!(ts.next_deadline().is_some_and(|d| d <= due));

    let _ = ts.session.advance_to(
        due - Duration::from_millis(1),
        Some(&ts.engine),
        &mut ts.host,
    );
    ts.state_mut().stage_workbench.wait_draft_writes();
    assert!(!file.exists());

    let _ = ts.session.advance_to(due, Some(&ts.engine), &mut ts.host);
    assert!(!ts.state().stage_workbench.draft_dirty());
    assert!(
        ts.state()
            .stage_workbench
            .draft_save_deadline_for_test()
            .is_none()
    );
    ts.state_mut().stage_workbench.wait_draft_writes();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "feat: twenty chars!!"
    );

    for _ in 0..20 {
        ts.dispatch(Action::CommitEditorBackspace);
    }
    assert!(file.exists());
    let due = ts
        .state()
        .stage_workbench
        .draft_save_deadline_for_test()
        .unwrap();
    let _ = ts.session.advance_to(due, Some(&ts.engine), &mut ts.host);
    ts.state_mut().stage_workbench.wait_draft_writes();
    assert!(!file.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn commit_draft_flushes_synchronously_on_exit_and_submit() {
    let (mut ts, dir, file) = draft_test_session("flush");
    ts.dispatch(Action::CommitEditorPaste("wip: exit flush".into()));
    assert!(!file.exists());
    let _ = ts.session.shutdown();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "wip: exit flush");

    ts.dispatch(Action::CommitEditorChar('!'));
    let due = ts
        .state()
        .stage_workbench
        .draft_save_deadline_for_test()
        .unwrap();
    let _ = ts.session.advance_to(due, Some(&ts.engine), &mut ts.host);
    ts.dispatch(Action::CommitEditorChar('?'));
    let _ = ts.session.shutdown();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "wip: exit flush!?");

    ts.dispatch(Action::CommitEditorChar('+'));
    let due = ts
        .state()
        .stage_workbench
        .draft_save_deadline_for_test()
        .unwrap();
    let _ = ts.session.advance_to(due, Some(&ts.engine), &mut ts.host);
    assert!(!ts.state().stage_workbench.draft_dirty());
    let _ = ts.session.shutdown();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "wip: exit flush!?+"
    );

    ts.dispatch(Action::CommitEditorChar('#'));
    assert!(ts.state().stage_workbench.draft_dirty());
    ts.dispatch(Action::SubmitCommit { and_push: false });
    assert!(!ts.state().stage_workbench.draft_dirty());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "wip: exit flush!?+#"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stage_review_fixes_amend_diff_gutter_click_draft_persistence_and_push_confirm() {
    let mut ts = TestSession::new(super::test_state(".".into()));
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot::default()),
        epoch: 1,
    });
    let tmp_dir = std::env::temp_dir().join(format!("jbgit-test-draft-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let draft_file = tmp_dir.join("jbgit-commit-draft");
    let _ = std::fs::remove_file(&draft_file);
    ts.state_mut()
        .stage_workbench
        .load_draft(draft_file.clone());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));

    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    ts.dispatch(Action::CommitEditorPaste("draft: unsent note".into()));
    assert!(
        ts.state()
            .stage_workbench
            .commit_history_candidates(ts.state().repo_snapshot.as_deref())
            .iter()
            .any(|c| c == "draft: unsent note")
    );
    let _ = ts.session.shutdown();
    let mut reloaded = AppState::new(PathBuf::from("."), None);
    reloaded.stage_workbench.load_draft(draft_file);
    assert_eq!(
        reloaded.stage_workbench.editor().text(),
        "draft: unsent note"
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);

    ts.deliver_engine_event(EngineEvent::AmendPreviewLoaded {
        preview: Some(AmendCommitPreview {
            short_sha: "1122334".into(),
            message: "feat: head commit".into(),
            files: vec![FileChange {
                path: "prev.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
                additions: 1,
                deletions: 1,
                is_binary: false,
                exists_in_workdir: true,
                old_oid: None,
                new_oid: None,
            }],
        }),
        epoch: 1,
    });
    let _ = ts.take_requests();
    ts.dispatch(Action::CommitToggleAmend);
    let reqs = ts.take_requests();
    assert!(
        reqs.iter()
            .any(|(r, _)| matches!(r, TaskRequest::LoadAmendPreview))
    );
    let amend_file_idx = ts
        .state()
        .stage_workbench
        .rows()
        .iter()
        .position(|r| matches!(r.kind, StageTreeRowKind::AmendFile { .. }))
        .expect("AmendFile row");
    ts.dispatch(Action::SelectCommitStageRow(amend_file_idx));
    assert_eq!(
        ts.state()
            .stage_workbench
            .current_diff_key()
            .map(|k| k.side),
        Some(StageDiffSide::AmendCommit)
    );

    ts.deliver_engine_event(EngineEvent::AmendPreviewLoaded {
        preview: Some(AmendCommitPreview {
            short_sha: "5566778".into(),
            message: "feat: newer head commit".into(),
            files: vec![],
        }),
        epoch: 2,
    });
    assert_eq!(
        ts.state().stage_workbench.editor().text(),
        "feat: newer head commit"
    );
    ts.dispatch(Action::CommitToggleAmend);

    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot {
            staged: vec![StageEntry {
                path: "src/lib.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
            }],
            unstaged: vec![StageEntry {
                path: "src/lib.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
            }],
            ..Default::default()
        }),
        epoch: 2,
    });
    ts.dispatch(Action::StageToggleGroupByDir);
    ts.dispatch(Action::SelectCommitStageRow(3));
    let vcs = b"old = value;\nsecond old\nlet x = old_val;\n";
    let staged = b"local = staged;\nsecond staged\nlet x = staged_val;\n";
    let local = b"local = value;\nsecond local\nlet x = local_val;\n";
    let tracker = jbgit_core::StageLineTracker::new(vcs, staged, local);
    let (hunks, is_truncated) = tracker.build_interactive_hunks(false, DiffContext::Three, 20_000);
    ts.deliver_engine_event(EngineEvent::StageFileDiffLoaded {
        diff: Arc::new(ThreeDocStageDiff {
            key: StageDiffKey {
                path: "src/lib.rs".into(),
                old_path: None,
                side: StageDiffSide::Unstaged,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            vcs_exists: true,
            staged_exists: true,
            local_exists: true,
            vcs_bytes: vcs.to_vec(),
            staged_bytes: staged.to_vec(),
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
        }),
        epoch: 9,
    });

    let buf = ts.render(120, 36);
    let mut gutter_pos = None;
    for y in 0..36 {
        for x in 0..120 {
            if buf[(x, y)].symbol() == "▚" {
                gutter_pos = Some((x, y));
                break;
            }
        }
        if gutter_pos.is_some() {
            break;
        }
    }
    let (gx, gy) = gutter_pos.expect("mixed 3-way gutter bar rendered");
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), gx, gy);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ThreeWayInspector { .. })
    ));
    let top = ts.render(75, 10);
    assert!(!super::screen_text(&top).contains("old_val"));
    // The worktree differs from the index at "value" and from HEAD at "local".
    // Both words must be highlighted, even though comparisons arrive out of order.
    let row = (0..10)
        .find(|&y| super::row_text(&top, y).contains("local = value;"))
        .unwrap();
    let x = (0..75).find(|&x| top[(x, row)].symbol() == "l").unwrap();
    assert_ne!(top[(x, row)].bg, top[(x + 6, row)].bg);
    assert_eq!(top[(x, row)].bg, top[(x + 8, row)].bg);
    ts.send_key(KeyCode::PageDown, KeyModifiers::NONE);
    assert!(super::screen_text(&ts.render(75, 10)).contains("old_val"));
    ts.render(120, 36);
    assert_eq!(
        ts.state().modal_stack.read_only_scroll().unwrap().offset(),
        0
    );
    ts.dispatch(Action::PopModal);
    assert!(ts.state().modal_stack.three_way_range_idx().is_none());

    ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    for ch in [']', 'c'] {
        ts.send_key(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    assert_eq!(
        ts.state().stage_workbench.diff_context(),
        DiffContext::Three
    );

    let _ = ts.take_requests();
    let mut snap = super::snapshot();
    snap.remotes = super::remote_infos(&["origin"]);
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(snap),
        epoch: 10,
    });
    ts.deliver_engine_event(EngineEvent::CommitCompleted(CommitOutcome {
        success: true,
        commit_oid: Some(jbgit_core::Oid::from_bytes([12u8; 20])),
        short_sha: Some("abc1234".into()),
        summary: "Committed abc1234".into(),
        error_output: None,
        and_push: true,
        preserved_message: None,
    }));
    assert!(ts.take_git_ops().is_empty());
    assert!(
        matches!(
            ts.state().modal_stack.last(),
            Some(ModalLayer::PushDialog(_))
        ),
        "Commit & Push must flow into full PushDialog"
    );
    // Confirming PushDialog and receiving PushRejected must open the Push Rejected dialog.
    ts.dispatch(Action::PushConfirm);
    let push_op = ts
        .take_git_ops()
        .into_iter()
        .find(|op| matches!(op, jbgit_core::GitOp::Push { .. }))
        .expect("confirming Commit & Push PushDialog must emit typed GitOp::Push");
    let rejected = jbgit_core::GitOpOutcome::failed(push_op, jbgit_core::GitFailure::PushRejected);
    ts.deliver_engine_event(EngineEvent::GitOpFinished(rejected));
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::Dialog(d))
            if matches!(d.as_ref(), crate::dialogs::Dialog::Choice(c) if c.title == ts.state().i18n.t("dialog.push.rejected_title"))
    ));
}

#[test]
fn vertical_layout_ratios_render_drag_and_reset() {
    let temp = tempfile::tempdir().unwrap();
    let cfg_dir = temp.path().join(".jbgit");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("jbgit.toml"),
        r#"
[layout]
log_details_ratio = [1, 3]
log_diff_right_ratio = [3, 1]
log_diff_bottom_ratio = [2, 3]
commit_left_ratio = [3, 1]
stash_preview_ratio = [1, 1]
"#,
    )
    .unwrap();

    let mut ts = TestSession::new(AppState::new(temp.path().to_path_buf(), None));
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(RepoSnapshot {
            repo_name: "demo".into(),
            workdir: temp.path().to_path_buf(),
            git_dir: temp.path().join(".git"),
            common_dir: temp.path().join(".git"),
            state: RepositoryState::Clean,
            is_unborn_head: false,
            user_name: None,
            user_email: None,
            recent_branches: vec![],
            stashes: vec![StashEntry {
                index: 0,
                oid: Oid::from_bytes([2u8; 20]),
                message: "WIP on main: test".into(),
                timestamp: 1_700_000_000,
            }],
            ongoing_onto: None,
            bisect: None,
            remotes: Vec::new(),
            worktrees: Vec::new(),
            submodules: Vec::new(),
            has_lfs: false,
            is_shallow: false,
            loaded_limit: 0,
            has_more_commits: false,
            head_branch: Some("main".into()),
            head_oid: Some(Oid::from_bytes([1u8; 20])),
            refs: vec![],
            commits: Default::default(),
        }),
        epoch: 1,
    });

    assert!((ts.state().splitters.ratio(SplitterId::LogDetailsVertical) - 0.25).abs() < 1e-4);
    assert!(
        (ts.state()
            .splitters
            .ratio(SplitterId::LogDiffRightHorizontal)
            - 0.75)
            .abs()
            < 1e-4
    );
    assert!(
        (ts.state()
            .splitters
            .ratio(SplitterId::LogDiffBottomVertical)
            - 0.40)
            .abs()
            < 1e-4
    );
    assert!((ts.state().splitters.ratio(SplitterId::CommitLeftVertical) - 0.75).abs() < 1e-4);
    assert!((ts.state().splitters.ratio(SplitterId::StashPreviewVertical) - 0.50).abs() < 1e-4);

    let cases = [
        (
            WorkspaceTab::Log,
            None,
            SplitterId::LogDetailsVertical,
            SplitAxis::Vertical,
            0.25f32,
            6i16,
        ),
        (
            WorkspaceTab::Log,
            Some(crate::log_view::DiffPreviewDock::Right),
            SplitterId::LogDiffRightHorizontal,
            SplitAxis::Horizontal,
            0.75f32,
            -15i16,
        ),
        (
            WorkspaceTab::Log,
            Some(crate::log_view::DiffPreviewDock::Bottom),
            SplitterId::LogDiffBottomVertical,
            SplitAxis::Vertical,
            0.40f32,
            6i16,
        ),
        (
            WorkspaceTab::Commit,
            None,
            SplitterId::CommitLeftVertical,
            SplitAxis::Vertical,
            0.75f32,
            -6i16,
        ),
        (
            WorkspaceTab::Stash,
            None,
            SplitterId::StashPreviewVertical,
            SplitAxis::Vertical,
            0.50f32,
            5i16,
        ),
    ];

    for (tab, dock, splitter_id, expected_axis, expected_default, delta) in cases {
        ts.dispatch(Action::SwitchTab(tab));
        if let Some(d) = dock {
            ts.state_mut().log.details.diff_preview = true;
            ts.state_mut().log.details.diff_dock = d;
        } else {
            ts.state_mut().log.details.diff_preview = false;
        }
        let _ = ts.render(120, 40);

        let (axis, container) = ts
            .state()
            .splitter_containers
            .get(&splitter_id)
            .copied()
            .unwrap_or_else(|| panic!("splitter {splitter_id:?} not registered on {tab:?}"));
        assert_eq!(axis, expected_axis);

        let split = ts
            .state()
            .splitters
            .split(container, splitter_id, expected_axis);
        assert!(!split.collapsed);
        let (div_x, div_y, target_x, target_y) = match expected_axis {
            SplitAxis::Vertical => (
                split.divider.x + 2,
                split.divider.y,
                split.divider.x + 2,
                (split.divider.y as i16 + delta) as u16,
            ),
            SplitAxis::Horizontal => (
                split.divider.x,
                split.divider.y + 2,
                (split.divider.x as i16 + delta) as u16,
                split.divider.y + 2,
            ),
        };

        ts.send_mouse(MouseEventKind::Down(MouseButton::Left), div_x, div_y);
        assert!(ts.state().drag_state.is_some());

        ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), target_x, target_y);
        let dragged = ts.state().splitters.ratio(splitter_id);
        if delta > 0 {
            assert!(dragged > expected_default);
        } else {
            assert!(dragged < expected_default);
        }

        ts.send_mouse(MouseEventKind::Up(MouseButton::Left), target_x, target_y);

        let _ = ts.render(120, 40);
        let split2 = ts
            .state()
            .splitters
            .split(container, splitter_id, expected_axis);
        let (reset_x, reset_y) = match expected_axis {
            SplitAxis::Vertical => (split2.divider.x + 2, split2.divider.y),
            SplitAxis::Horizontal => (split2.divider.x, split2.divider.y + 2),
        };
        for _ in 0..2 {
            ts.send_mouse(MouseEventKind::Down(MouseButton::Left), reset_x, reset_y);
        }
        assert!(
            (ts.state().splitters.ratio(splitter_id) - expected_default).abs() < 1e-4,
            "reset for {splitter_id:?} expected {expected_default}, got {}",
            ts.state().splitters.ratio(splitter_id)
        );
    }
}

#[test]
fn collapsed_console_ignores_splitter_keys_in_both_panes() {
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    let divider = |ts: &TestSession| {
        ts.state()
            .splitters
            .ratio(SplitterId::ConsoleMainHorizontal)
    };
    ts.render(120, 30);
    let initial = divider(&ts);
    for key in ['>', '<'] {
        for pane in [PaneId::ConsoleCommandList, PaneId::ConsoleOutputDetail] {
            ts.dispatch(Action::FocusPane(pane));
            ts.render(40, 12);
            ts.send_key(KeyCode::Char(key), KeyModifiers::SHIFT);
            ts.render(120, 30);
            assert_eq!(divider(&ts), initial, "{pane:?} {key}");
        }
    }
    ts.send_key(KeyCode::Char('>'), KeyModifiers::SHIFT);
    assert!(divider(&ts) > initial);
}

#[test]
fn collapsed_console_empty_output_has_no_directional_prompt() {
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    for lang in ["zh-CN", "en-US"] {
        ts.state_mut().i18n = Arc::new(crate::i18n::I18n::load(lang, None));
        ts.render(40, 12);
        ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
        let text = super::screen_text(&ts.render(40, 12)).replace(' ', "");
        assert_eq!(ts.state().focused_pane, PaneId::ConsoleOutputDetail);
        assert!(
            text.contains(
                &ts.state()
                    .i18n
                    .t("view.console.empty_list")
                    .replace(' ', "")
            ),
            "{text}"
        );
        ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(ts.state().focused_pane, PaneId::ConsoleCommandList);
    }
}

#[test]
fn collapsed_console_follows_focus_and_restores_both_panes_on_resize() {
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    ts.state_mut().console.push_started(GitConsoleEntry {
        id: 1,
        started_at: Local::now(),
        duration_ms: Some(10),
        command_line: "git status".into(),
        output_lines: (0..40)
            .map(|i| ConsoleLine {
                stream: ConsoleStream::Stdout,
                text: format!("result-{i:02}"),
            })
            .collect(),
        exit_code: Some(0),
    });
    let list = ts.render(40, 12);
    assert!(super::screen_text(&list).contains("git status"));
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let detail = ts.render(40, 12);
    assert!(super::screen_text(&detail).contains("result-00"));
    assert!(
        ts.hit_center_of(|t| matches!(t, crate::hit_test::HitTarget::ConsoleCommandRow { .. }))
            .is_none()
    );
    ts.send_key(KeyCode::Char('G'), KeyModifiers::SHIFT);
    let end = ts.render(40, 12);
    assert!(super::screen_text(&end).contains("result-39"));
    assert!(super::screen_text(&end).contains("100%"));
    let wide = ts.render(120, 24);
    assert!(super::screen_text(&wide).contains("result-39"));
    assert!(
        ts.hit_center_of(|t| matches!(t, crate::hit_test::HitTarget::ConsoleCommandRow { .. }))
            .is_some()
    );
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    let list = ts.render(40, 12);
    assert!(!super::screen_text(&list).contains("result-"));
    assert_eq!(ts.state().focused_pane, PaneId::ConsoleCommandList);
}

#[test]
fn scrollbar_drag_long_output_keeps_intermediate_rows() {
    use crate::hit_test::HitTarget;
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    ts.state_mut().console.push_started(GitConsoleEntry {
        id: 1,
        started_at: Local::now(),
        duration_ms: Some(12),
        command_line: "git log".into(),
        output_lines: (0..1000)
            .map(|i| ConsoleLine {
                stream: ConsoleStream::Stdout,
                text: format!("line {i}"),
            })
            .collect(),
        exit_code: Some(0),
    });
    ts.render(140, 26);
    let target = ScrollTarget::Pane(crate::app::ScrollPane::ConsoleOutput);
    let region = ts
        .state()
        .hit_registry
        .find(|t| matches!(t, HitTarget::Scrollbar(id, _) if *id == target))
        .unwrap();
    let HitTarget::Scrollbar(_, bar) = region.target else {
        unreachable!()
    };
    let (x, y) = (bar.track.x, bar.track.y);
    let destination = bar.offset_at(y + 1, 0);
    assert!(destination > bar.page);
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), x, y + 1);
    let mut offset = ts.state().console.output_scroll();
    assert!(
        (1..bar.page).contains(&offset),
        "drag moved {offset} of {destination} rows in one step"
    );
    for _ in 0..10 {
        if offset == destination {
            break;
        }
        let buf = ts.render(140, 26);
        let pair = (buf[(x, y)].symbol(), buf[(x, y + 1)].symbol());
        assert!(matches!(pair, ("┃", "│") | ("│", "┃")));
        let due = ts
            .session
            .next_deadline()
            .expect("drag schedules another frame");
        // The details debounce can wake the session between two frames.
        let frame = Duration::from_millis(16);
        assert!(due <= ts.now() + frame);
        ts.advance_by(frame);
        let next = ts.state().console.output_scroll();
        assert!(next > offset && next - offset < bar.page);
        offset = next;
    }
    assert_eq!(offset, destination);
    assert_eq!(ts.render(140, 26)[(x, y + 1)].symbol(), "┃");

    // Release before the next timer, with multiple moves between paints.
    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), x, y + 2);
    let scheduled = ts.session.next_deadline().unwrap();
    ts.advance_by(Duration::from_millis(5));
    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), x, y + 3);
    assert_eq!(ts.session.next_deadline(), Some(scheduled));
    ts.send_mouse(MouseEventKind::Up(MouseButton::Left), x, y + 3);
    ts.advance_by(Duration::from_millis(200));
    assert_eq!(ts.state().console.output_scroll(), bar.offset_at(y + 3, 0));

    ts.render(140, 26);
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), x, y + 3);
    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), x, y + 4);
    let before_resize = ts.state().console.output_scroll();
    ts.send_event(Event::Resize(140, 28));
    ts.render(140, 28);
    ts.advance_by(Duration::from_millis(100));
    assert_eq!(ts.state().console.output_scroll(), before_resize);
    assert!(ts.state().drag_state.is_none());
}

#[test]
fn scrollbar_list_and_output_are_independent_and_hide_when_content_fits() {
    use crate::hit_test::HitTarget;
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    for id in 0..36 {
        ts.state_mut().console.push_started(GitConsoleEntry {
            id,
            started_at: Local::now(),
            duration_ms: Some(12),
            command_line: format!("git log {id}"),
            output_lines: (0..80)
                .map(|i| ConsoleLine {
                    stream: ConsoleStream::Stdout,
                    text: format!("输出 {i}"),
                })
                .collect(),
            exit_code: Some(0),
        });
    }
    let list = |t: &HitTarget| matches!(t, HitTarget::Scrollbar(ScrollTarget::Commands, _));
    let output = |t: &HitTarget| {
        matches!(
            t,
            HitTarget::Scrollbar(ScrollTarget::Pane(crate::app::ScrollPane::ConsoleOutput), _)
        )
    };
    let buf = ts.render(140, 26);
    let left = ts.region_of(list);
    let right = ts.region_of(output);
    for bar in [left, right] {
        assert_eq!(buf[(bar.x, bar.y)].symbol(), "┃");
        assert_eq!(buf[(bar.x, bar.bottom() - 1)].symbol(), "│");
    }
    let focus = ts.state().focused_pane;
    // Wheel events can arrive before the next frame. The first visible row
    // should follow every notch even when the selection was at the very top.
    for _ in 0..3 {
        ts.send_mouse(MouseEventKind::ScrollDown, left.x - 2, left.y);
    }
    ts.render(140, 26);
    assert_eq!(ts.state().console.selected_idx(), 3);
    let list_offset = |ts: &TestSession| {
        ts.state()
            .hit_registry
            .scrollbar(ScrollTarget::Commands)
            .unwrap()
            .offset
    };
    assert_eq!(list_offset(&ts), 3);
    ts.send_mouse(MouseEventKind::ScrollUp, left.x, left.y);
    ts.render(140, 26);
    assert_eq!(list_offset(&ts), 2);
    assert_eq!(ts.state().console.output_scroll(), 0);
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        left.x,
        left.bottom() - 1,
    );
    ts.send_mouse(
        MouseEventKind::Up(MouseButton::Left),
        left.x,
        left.bottom() - 1,
    );
    // Clicking the list scrollbar scrolls to the bottom without changing selection.
    assert_eq!(ts.state().console.selected_idx(), 2);
    let buf = ts.render(140, 26);
    assert_eq!(buf[(left.x, left.bottom() - 1)].symbol(), "┃");
    assert!(
        ts.hit_center_of(|t| matches!(t, HitTarget::ConsoleCommandRow { idx: 35 }))
            .is_some()
    );
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), right.x, right.y);
    ts.send_mouse(
        MouseEventKind::Drag(MouseButton::Left),
        right.x,
        right.bottom() - 1,
    );
    ts.send_mouse(
        MouseEventKind::Up(MouseButton::Left),
        right.x,
        right.bottom() - 1,
    );
    let buf = ts.render(140, 26);
    assert_eq!(
        ts.state().console.output_scroll(),
        ts.state().console_output_max_scroll()
    );
    assert_eq!(buf[(right.x, right.bottom() - 1)].symbol(), "┃");
    assert_eq!(ts.state().console.selected_idx(), 2);
    assert_eq!(ts.state().focused_pane, focus);
    ts.render(140, 60);
    assert!(ts.hit_center_of(list).is_none());
    assert!(ts.hit_center_of(output).is_some());
    ts.render(140, 100);
    assert!(ts.hit_center_of(output).is_none());
    assert!(ts.take_git_ops().is_empty());
}

#[test]
fn scrollbar_two_line_remote_rows_reach_last_entry_without_activating() {
    use crate::hit_test::HitTarget;
    use crate::widgets::scrollbar::ScrollTarget;
    let mut snap = super::snapshot();
    snap.remotes = (0..28)
        .map(|i| jbgit_core::RemoteInfo {
            name: format!("远端{i}"),
            fetch_url: Some(format!("path-{i}")),
            push_url: None,
            push_refspecs: Vec::new(),
        })
        .collect();
    let mut ts = TestSession::with_snapshot(snap);
    ts.dispatch(Action::OpenRemotes);
    ts.render(110, 24);
    let track = ts.region_of(|t| {
        matches!(
            t,
            HitTarget::Scrollbar(ScrollTarget::Pane(crate::app::ScrollPane::Remotes), _)
        )
    });
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        track.x,
        track.bottom() - 1,
    );
    ts.send_mouse(
        MouseEventKind::Up(MouseButton::Left),
        track.x,
        track.bottom() - 1,
    );
    let buf = ts.render(110, 24);
    assert!(
        matches!(ts.state().modal_stack.last(), Some(ModalLayer::Remotes(r)) if r.selected == 0)
    );
    let last = ts.region_of(|t| matches!(t, HitTarget::RemotesRow(27)));
    assert_eq!(last.right(), track.x);
    assert_eq!(buf[(track.x, track.bottom() - 1)].symbol(), "┃");
    assert!(ts.take_git_ops().is_empty());
}

#[test]
fn scrollbar_conflict_editor_clamps_on_resize_and_hides_cleanly() {
    use crate::hit_test::HitTarget;
    use crate::widgets::scrollbar::ScrollTarget;
    let doc = jbgit_core::ConflictDocument::from_three_way(
        "conflict.txt",
        "a\n<<<<<<< HEAD\nb1\n=======\nb2\n>>>>>>> theirs\nc\n",
        Some("a\nb\nc\n"),
        Some("a\nb1\nc\n"),
        Some("a\nb2\nc\n"),
        Default::default(),
    );
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.state_mut()
        .modal_stack
        .open_conflict_resolver(crate::app::ConflictMergeState {
            path: "conflict.txt".into(),
            doc: Some(doc),
            inline_editor: Some(crate::app::ConflictInlineEditor {
                block_idx: 0,
                lines: (0..6).map(|i| format!("ed_line_{i}")).collect(),
                cursor_row: 0,
                cursor_col: 0,
                h_scroll: 0,
                v_scroll: 0,
            }),
            ..Default::default()
        });

    // At a short terminal height the inline editor overflows and shows a scrollbar.
    ts.render(90, 14);
    let ed_bar = |t: &HitTarget| {
        matches!(
            t,
            HitTarget::Scrollbar(
                ScrollTarget::Pane(crate::app::ScrollPane::ConflictEditor),
                _
            )
        )
    };
    let bar = ts.region_of(ed_bar);
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        bar.x,
        bar.bottom() - 1,
    );
    ts.send_mouse(
        MouseEventKind::Up(MouseButton::Left),
        bar.x,
        bar.bottom() - 1,
    );
    let scrolled = ts
        .state()
        .modal_stack
        .conflict_merge()
        .unwrap()
        .inline_editor
        .as_ref()
        .unwrap()
        .v_scroll;
    assert!(scrolled > 0);

    // Growing the terminal makes all 6 lines fit: scrollbar hides and v_scroll clamps to 0.
    let buf = ts.render(90, 30);
    assert!(ts.hit_center_of(ed_bar).is_none());
    let after = ts
        .state()
        .modal_stack
        .conflict_merge()
        .unwrap()
        .inline_editor
        .as_ref()
        .unwrap()
        .v_scroll;
    assert_eq!(after, 0);
    let screen = super::screen_text(&buf);
    assert!(screen.contains("ed_line_0"), "{screen}");
    assert!(screen.contains("ed_line_5"), "{screen}");
}

#[test]
fn scrollbar_docked_log_diff_and_details_wheel_are_independent() {
    use crate::hit_test::HitTarget;
    use crate::log_view::DiffPreviewDock;
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(super::snapshot());
    let head = ts.state().repo_snapshot.as_ref().unwrap().commits[0].oid;
    let details_key = jbgit_core::DetailsKey::single(head);
    let long_msg = (0..60)
        .map(|i| format!("Commit detail line {i} 中文说明"))
        .collect::<Vec<_>>()
        .join("\n");
    let detail = jbgit_core::CommitDetails {
        oid: head,
        parents: Vec::new(),
        author: jbgit_core::PersonStamp {
            name: "Alice".into(),
            email: "a@example.com".into(),
            time: 1_700_000_000,
            offset_minutes: 0,
        },
        committer: jbgit_core::PersonStamp {
            name: "Alice".into(),
            email: "a@example.com".into(),
            time: 1_700_000_000,
            offset_minutes: 0,
        },
        message: long_msg,
        signature: jbgit_core::CommitSignature::default(),
    };
    let change = jbgit_core::FileChange {
        path: "src/lib.rs".into(),
        old_path: None,
        kind: jbgit_core::FileStatusKind::Modified,
        additions: 60,
        deletions: 0,
        is_binary: false,
        exists_in_workdir: true,
        old_oid: None,
        new_oid: None,
    };
    ts.deliver_engine_event(jbgit_engine::EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        epoch: 0,
        bundle: Arc::new(jbgit_core::CommitChangesBundle {
            key: details_key.clone(),
            details: vec![detail],
            changes: vec![change],
        }),
    });
    let diff_key = jbgit_core::FileDiffKey {
        details: details_key,
        path: "src/lib.rs".into(),
        old_path: None,
        context: jbgit_core::DiffContext::default(),
        whitespace: jbgit_core::WhitespaceMode::Default,
    };
    ts.deliver_engine_event(jbgit_engine::EngineEvent::FileDiffLoaded {
        slot: jbgit_core::RequestSlotId::LogFileDiff,
        epoch: 0,
        diff: Arc::new(jbgit_core::FileDiff {
            key: diff_key,
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
            hunks: vec![jbgit_core::DiffHunk {
                header: "@@ -1,0 +1,60 @@".into(),
                lines: (0..60)
                    .map(|i| jbgit_core::DiffLine {
                        kind: jbgit_core::DiffLineKind::Added,
                        old_lineno: None,
                        new_lineno: Some(i + 1),
                        text: format!("let v{i} = {i};"),
                        word_ranges: Vec::new(),
                    })
                    .collect(),
            }],
        }),
    });
    ts.state_mut().log.details.diff_preview = true;
    ts.state_mut().log.details.diff_dock = DiffPreviewDock::Bottom;
    ts.render(140, 36);

    let details_bar = ts.region_of(|t| {
        matches!(
            t,
            HitTarget::Scrollbar(ScrollTarget::Pane(crate::app::ScrollPane::LogDetails), _)
        )
    });
    let diff_bar = ts.region_of(|t| {
        matches!(
            t,
            HitTarget::Scrollbar(ScrollTarget::Pane(crate::app::ScrollPane::LogDiff), _)
        )
    });

    ts.send_mouse(MouseEventKind::ScrollDown, details_bar.x, details_bar.y);
    assert!(ts.state().log.details.details_scroll.offset() > 0);
    assert_eq!(ts.state().log.details.diff.scroll.offset(), 0);

    let details_after = ts.state().log.details.details_scroll.offset();
    ts.send_mouse(MouseEventKind::ScrollDown, diff_bar.x, diff_bar.y);
    assert!(ts.state().log.details.diff.scroll.offset() > 0);
    assert_eq!(
        ts.state().log.details.details_scroll.offset(),
        details_after
    );
}

#[test]
fn scrollbar_rebase_entries_and_files_wheel_steps_one_by_one() {
    use crate::dialogs::{Dialog, RebaseTodoDialog};
    use crate::hit_test::HitTarget;
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(super::snapshot());
    let entries: Vec<_> = (0..18)
        .map(|i| jbgit_core::TodoEntry::pick(super::oid(i + 10), format!("commit {i}")))
        .collect();
    let subjects: Vec<String> = (0..18).map(|i| format!("commit {i}")).collect();
    let dlg = RebaseTodoDialog::new(Some(super::oid(1)), entries, subjects);
    let _ = ts.take_requests();
    ts.dispatch(Action::OpenDialog(Box::new(Dialog::RebaseTodo(dlg))));
    let details_key = jbgit_core::DetailsKey::single(super::oid(10));
    let changes: Vec<_> = (0..12)
        .map(|i| jbgit_core::FileChange {
            path: format!("src/file_{i}.rs"),
            old_path: None,
            kind: jbgit_core::FileStatusKind::Modified,
            additions: 1,
            deletions: 0,
            is_binary: false,
            exists_in_workdir: true,
            old_oid: None,
            new_oid: None,
        })
        .collect();
    ts.deliver_engine_event(jbgit_engine::EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::RebaseCommitDetails,
        epoch: 1,
        bundle: Arc::new(jbgit_core::CommitChangesBundle {
            key: details_key,
            details: Vec::new(),
            changes,
        }),
    });
    ts.render(100, 22);

    let entries_bar =
        ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::RebaseEntries, _)));
    let files_bar =
        ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::RebaseFiles, _)));

    // Wheel on RebaseFiles steps 0 -> 1 -> 2 -> 1 without jumping a full page.
    ts.send_mouse(MouseEventKind::ScrollDown, files_bar.x, files_bar.y);
    let sel_file = |ts: &TestSession| match ts.state().modal_stack.last() {
        Some(ModalLayer::Dialog(d)) => match d.as_ref() {
            Dialog::RebaseTodo(r) => (r.selected, r.selected_file),
            _ => panic!("expected RebaseTodo"),
        },
        _ => panic!("expected dialog"),
    };
    assert_eq!(sel_file(&ts), (0, 1));
    ts.send_mouse(MouseEventKind::ScrollDown, files_bar.x, files_bar.y);
    assert_eq!(sel_file(&ts), (0, 2));
    ts.send_mouse(MouseEventKind::ScrollUp, files_bar.x, files_bar.y);
    assert_eq!(sel_file(&ts), (0, 1));

    // Wheel on RebaseEntries scrollbar AND body rows (DialogOption) steps 0 -> 1 -> 0.
    ts.send_mouse(MouseEventKind::ScrollDown, entries_bar.x, entries_bar.y);
    assert_eq!(sel_file(&ts).0, 1);
    let row_hit = ts.region_of(|t| matches!(t, HitTarget::DialogOption(1)));
    ts.send_mouse(MouseEventKind::ScrollDown, row_hit.x + 2, row_hit.y);
    assert_eq!(sel_file(&ts).0, 2);
    ts.send_mouse(MouseEventKind::ScrollUp, row_hit.x + 2, row_hit.y);
    assert_eq!(sel_file(&ts).0, 1);
    ts.send_mouse(MouseEventKind::ScrollUp, entries_bar.x, entries_bar.y);
    assert_eq!(sel_file(&ts).0, 0);
}

#[test]
fn scrollbar_file_history_reaches_load_more_row() {
    use crate::hit_test::HitTarget;
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(super::snapshot());
    let head = ts.state().repo_snapshot.as_ref().unwrap().commits[0].oid;
    ts.dispatch(Action::OpenFileHistory {
        path: "src/app.rs".into(),
        start_oid: Some(head),
        follow_renames: true,
        line_range: None,
    });
    let entries: Vec<_> = (0..25)
        .map(|i| jbgit_core::FileHistoryEntry {
            oid: super::oid(i + 20),
            author_name: "Alice".into(),
            author_time: 1_700_000_000 - (i as i64) * 60,
            summary: format!("change {i}"),
            path_at_commit: "src/app.rs".into(),
            old_path: None,
            kind: jbgit_core::FileStatusKind::Modified,
            additions: 1,
            deletions: 0,
            is_binary: false,
            range_patch: None,
        })
        .collect();
    ts.deliver_engine_event(jbgit_engine::EngineEvent::FileHistoryLoaded {
        epoch: 1,
        bundle: Arc::new(jbgit_core::FileHistoryBundle {
            key: jbgit_core::FileHistoryKey::new("src/app.rs", Some(head), true, None),
            entries,
            truncated: true,
        }),
    });
    ts.render(120, 24);
    let track = ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::History, _)));
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        track.x,
        track.bottom() - 1,
    );
    ts.send_mouse(
        MouseEventKind::Up(MouseButton::Left),
        track.x,
        track.bottom() - 1,
    );
    let buf = ts.render(120, 24);
    let fh = ts.state().modal_stack.file_history().unwrap();
    assert_eq!(fh.selected, 0);
    assert!(
        ts.hit_center_of(|t| matches!(t, HitTarget::FileHistoryLoadMore))
            .is_some(),
        "Load More tail row must be scrolled into view"
    );
    assert_eq!(buf[(track.x, track.bottom() - 1)].symbol(), "┃");
}

#[test]
fn scrollbar_shallow_log_drag_survives_bottom_banner_and_rapid_reversal() {
    use crate::hit_test::HitTarget;
    use crate::widgets::scrollbar::ScrollTarget;
    let mut snap = super::snapshot();
    snap.is_shallow = true;
    snap.has_more_commits = false;
    let commits: Vec<_> = (0..35)
        .map(|i| jbgit_core::CommitSummary {
            oid: super::oid(i + 1),
            parents: if i + 1 < 35 {
                vec![super::oid(i + 2)]
            } else {
                Vec::new()
            },
            author_name: "Alice".into(),
            author_email: "a@example.com".into(),
            timestamp: 1_700_000_000 - (i as i64) * 60,
            author_timestamp: 1_700_000_000 - (i as i64) * 60,
            subject: format!("commit {i}"),
            body: String::new(),
        })
        .collect();
    snap.head_oid = Some(commits[0].oid);
    snap.commits = Arc::new(commits);
    let mut ts = TestSession::with_snapshot(snap);
    ts.render(120, 20);
    let track = ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::Log, _)));

    // Grab thumb at top and drag all the way to the bottom (triggers shallow banner shrink).
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), track.x, track.y);
    ts.send_mouse(
        MouseEventKind::Drag(MouseButton::Left),
        track.x,
        track.bottom() - 1,
    );
    assert_eq!(ts.state().log.graph.selected_idx, 0);
    assert!(ts.state().log.graph.scroll_offset > 0);
    ts.render(120, 20);
    assert!(
        ts.hit_center_of(|t| matches!(
            t,
            HitTarget::CommitTableRow {
                visible_row: 34,
                ..
            }
        ))
        .is_some(),
        "dragging to bottom must reveal the last commit without altering selection"
    );

    // Without releasing the mouse button, drag back up to the top: must not stall.
    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), track.x, track.y);
    assert_eq!(ts.state().log.graph.scroll_offset, 0);
    assert_eq!(ts.state().log.graph.selected_idx, 0);

    // Rapid down then partial up BEFORE a repaint: live offset prevents swallowed reversal.
    ts.render(120, 20);
    let mid = track.y + track.height / 2;
    ts.send_mouse(
        MouseEventKind::Drag(MouseButton::Left),
        track.x,
        track.bottom() - 1,
    );
    let bottom_off = ts.state().log.graph.scroll_offset;
    assert!(bottom_off > 0);
    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), track.x, mid);
    assert!(ts.state().log.graph.scroll_offset < bottom_off);
    ts.send_mouse(MouseEventKind::Up(MouseButton::Left), track.x, mid);
}

#[test]
fn scrollbar_tree_browser_list_wheel_and_click_preserve_preview_focus() {
    use crate::hit_test::HitTarget;
    use crate::tree_browser::{TreeBrowserFocus, TreeBrowserState};
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(super::snapshot());
    let head = ts.state().repo_snapshot.as_ref().unwrap().commits[0].oid;
    let mut tb = TreeBrowserState::new(head, "HEAD".into());
    let entries: Vec<_> = (0..30)
        .map(|i| jbgit_core::TreeEntry {
            path: format!("f_{i:02}.rs"),
            name: format!("f_{i:02}.rs"),
            kind: jbgit_core::TreeEntryKind::Blob,
            oid: super::oid(i + 50),
            mode: 0o100644,
            size: Some(10),
            symlink_target: None,
        })
        .collect();
    tb.on_listing(Arc::new(jbgit_core::TreeListing {
        key: jbgit_core::TreeKey {
            oid: head,
            dir: String::new(),
        },
        entries,
    }));
    tb.focus = TreeBrowserFocus::Preview;
    ts.state_mut()
        .modal_stack
        .push(ModalLayer::TreeBrowser(Box::new(tb)));
    ts.render(110, 20);

    let track = ts.region_of(|t| {
        matches!(
            t,
            HitTarget::Scrollbar(
                ScrollTarget::Pane(crate::app::ScrollPane::TreeBrowserList),
                _
            )
        )
    });
    // Wheel on TreeBrowserList scrollbar scrolls the tree list even while Preview has focus.
    ts.send_mouse(MouseEventKind::ScrollDown, track.x, track.y);
    let tb = ts.state().modal_stack.tree_browser().unwrap();
    assert_eq!(tb.selected, 1);
    assert_eq!(tb.scroll.offset(), 1);
    assert_eq!(tb.focus, TreeBrowserFocus::Preview);

    // Track click on TreeBrowserList jumps viewport to the end without stealing Preview focus or selection.
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        track.x,
        track.bottom() - 1,
    );
    ts.send_mouse(
        MouseEventKind::Up(MouseButton::Left),
        track.x,
        track.bottom() - 1,
    );
    ts.render(110, 20);
    let tb = ts.state().modal_stack.tree_browser().unwrap();
    assert_eq!(tb.selected, 1);
    assert_eq!(tb.focus, TreeBrowserFocus::Preview);
    assert!(
        ts.hit_center_of(|t| matches!(t, HitTarget::TreeBrowserRow(29)))
            .is_some(),
        "last tree entry must be visible after scrolling to bottom"
    );
}

#[test]
fn scrollbar_drag_preserves_log_multi_selection_and_file_history_focus() {
    use crate::hit_test::HitTarget;
    use crate::log_view::FileHistoryFocus;
    use crate::widgets::scrollbar::ScrollTarget;

    // 1. Log scrollbar drag preserves multi-selection.
    let mut snap = super::snapshot();
    let base = snap.commits.last().unwrap().clone();
    let mut commits = (*snap.commits).clone();
    for i in 20..80 {
        commits.push(jbgit_core::CommitSummary {
            oid: super::oid(i),
            subject: format!("commit {i}"),
            ..base.clone()
        });
    }
    snap.commits = commits.into();
    let mut ts = TestSession::with_snapshot(snap);
    ts.dispatch(Action::ExtendLogSelectionTo(3));
    let selected_before = ts.state().log.graph.selected_rows_vec();
    assert_eq!(selected_before, vec![0, 1, 2, 3]);
    ts.render(120, 16);
    let track = ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::Log, _)));
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), track.x, track.y);
    ts.send_mouse(
        MouseEventKind::Drag(MouseButton::Left),
        track.x,
        track.bottom() - 1,
    );
    ts.send_mouse(
        MouseEventKind::Up(MouseButton::Left),
        track.x,
        track.bottom() - 1,
    );
    assert_eq!(ts.state().log.graph.selected_rows_vec(), selected_before);
    assert!(ts.state().log.graph.scroll_offset > 0);

    // 2. Track click then dragging back across the click row in Mode::Cells must
    //    not snap back to the pre-click offset.
    let mid = track.y + track.height / 2;
    ts.render(120, 16);
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), track.x, track.y);
    ts.send_mouse(MouseEventKind::Up(MouseButton::Left), track.x, track.y);
    ts.render(120, 16);
    assert_eq!(ts.state().log.graph.scroll_offset, 0);
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), track.x, mid);
    let clicked_off = ts.state().log.graph.scroll_offset;
    assert!(clicked_off > 0);
    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), track.x, mid + 2);
    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), track.x, mid);
    ts.send_mouse(MouseEventKind::Up(MouseButton::Left), track.x, mid);
    assert_eq!(ts.state().log.graph.scroll_offset, clicked_off);

    // 3. FileHistory affected-files scrollbar drag preserves focus in History pane.
    let head = ts.state().repo_snapshot.as_ref().unwrap().commits[0].oid;
    ts.dispatch(Action::OpenFileHistory {
        path: "src/app.rs".into(),
        start_oid: Some(head),
        follow_renames: true,
        line_range: None,
    });
    let entries = vec![jbgit_core::FileHistoryEntry {
        oid: head,
        author_name: "Alice".into(),
        author_time: 1_700_000_000,
        summary: "init".into(),
        path_at_commit: "src/app.rs".into(),
        old_path: None,
        kind: jbgit_core::FileStatusKind::Modified,
        additions: 1,
        deletions: 0,
        is_binary: false,
        range_patch: None,
    }];
    ts.deliver_engine_event(jbgit_engine::EngineEvent::FileHistoryLoaded {
        epoch: 1,
        bundle: Arc::new(jbgit_core::FileHistoryBundle {
            key: jbgit_core::FileHistoryKey::new("src/app.rs", Some(head), true, None),
            entries,
            truncated: false,
        }),
    });
    let details_key = jbgit_core::DetailsKey::single(head);
    let changes: Vec<_> = (0..30)
        .map(|i| jbgit_core::FileChange {
            path: format!("src/f{i}.rs"),
            old_path: None,
            kind: jbgit_core::FileStatusKind::Modified,
            additions: 1,
            deletions: 0,
            is_binary: false,
            exists_in_workdir: true,
            old_oid: None,
            new_oid: None,
        })
        .collect();
    ts.deliver_engine_event(jbgit_engine::EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::FileHistoryCommitDetails,
        epoch: 1,
        bundle: Arc::new(jbgit_core::CommitChangesBundle {
            key: details_key,
            details: Vec::new(),
            changes,
        }),
    });
    ts.state_mut()
        .modal_stack
        .file_history_mut()
        .unwrap()
        .show_affected_files = true;
    ts.state_mut().modal_stack.file_history_mut().unwrap().focus = FileHistoryFocus::Commits;
    ts.render(120, 24);
    let aff_track = ts.region_of(|t| matches!(t, HitTarget::Scrollbar(ScrollTarget::Affected, _)));
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        aff_track.x,
        aff_track.bottom() - 1,
    );
    ts.send_mouse(
        MouseEventKind::Up(MouseButton::Left),
        aff_track.x,
        aff_track.bottom() - 1,
    );
    let fh = ts.state().modal_stack.file_history().unwrap();
    assert_eq!(fh.focus, FileHistoryFocus::Commits);
    assert_eq!(fh.affected_selected, 0);
}

#[test]
fn stage_scrollbar_drag_keeps_multi_selection() {
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot {
            unstaged: (0..60)
                .map(|n| StageEntry {
                    path: format!("file{n}.rs"),
                    old_path: None,
                    kind: FileStatusKind::Modified,
                })
                .collect(),
            ..Default::default()
        }),
        epoch: 1,
    });
    ts.dispatch(Action::SelectCommitStageRow(1));
    ts.dispatch(Action::StageToggleMulti(1));
    ts.dispatch(Action::StageToggleMulti(2));
    let selected = ts.state().stage_workbench.multi_selected().clone();
    assert_eq!(selected.len(), 2);
    let cursor = ts.state().stage_workbench.selected_idx();
    ts.render(120, 22);
    ts.drag_scrollbar_to_bottom(ScrollTarget::Stage);
    ts.render(120, 22);
    let bar = ts
        .state()
        .hit_registry
        .scrollbar(ScrollTarget::Stage)
        .unwrap();
    assert_eq!(bar.offset, bar.max_scroll);
    assert_eq!(ts.state().stage_workbench.multi_selected(), &selected);
    assert_eq!(ts.state().stage_workbench.selected_idx(), cursor);
}

#[test]
fn hook_error_scrollbar_reaches_wrapped_tail_and_preserves_close_keys() {
    let target = crate::app::ScrollPane::ReadOnlyModal.into();
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.state_mut().modal_stack.push(ModalLayer::HookError {
        scroll: crate::app::ScrollViewport::new(),
        output: format!("{}\nEND_OF_HOOK", "报错".repeat(400)),
    });
    let first = ts.render(50, 12);
    assert!(!super::screen_text(&first).contains("END_OF_HOOK"));
    let track = ts.state().hit_registry.scrollbar(target).unwrap().track;
    ts.send_mouse(MouseEventKind::ScrollDown, track.x - 2, track.y);
    assert_ne!(
        ts.render(50, 12)[(track.x, track.y)],
        first[(track.x, track.y)]
    );
    ts.send_key(KeyCode::End, KeyModifiers::NONE);
    assert!(super::screen_text(&ts.render(50, 12)).contains("END_OF_HOOK"));
    ts.send_key(KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(
        ts.render(50, 12)[(track.x, track.y)],
        first[(track.x, track.y)]
    );
    ts.drag_scrollbar_to_bottom(target);
    assert!(super::screen_text(&ts.render(50, 12)).contains("END_OF_HOOK"));
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(ts.state().modal_stack.last().is_none());
}

#[test]
fn word_wrap_message_click_uses_scroll_offset_and_wide_glyphs() {
    use crate::dialogs::{Dialog, MessageDialog, MessageIntent};
    use crate::widgets::scrollbar::ScrollTarget;
    let mut ts = TestSession::with_snapshot(super::snapshot());
    let draft = "prefix\n".repeat(16) + "👩‍💻hello";
    ts.dispatch(Action::OpenDialog(Box::new(Dialog::Message(
        MessageDialog::new("Edit", draft, MessageIntent::RewordHead),
    ))));
    ts.render(48, 14);
    let bar = ts
        .state()
        .hit_registry
        .scrollbar(ScrollTarget::Message)
        .unwrap();
    assert!(bar.offset > 0);
    let Some(ModalLayer::Dialog(d)) = ts.state().modal_stack.last() else {
        panic!()
    };
    let Dialog::Message(msg) = d.as_ref() else {
        panic!()
    };
    let (area, _) = msg.viewport.get().unwrap();
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        area.x + 2,
        area.bottom() - 1,
    );
    ts.send_key(KeyCode::Right, KeyModifiers::NONE);
    ts.send_key(KeyCode::Char('!'), KeyModifiers::NONE);
    let Some(ModalLayer::Dialog(d)) = ts.state().modal_stack.last() else {
        panic!()
    };
    let Dialog::Message(msg) = d.as_ref() else {
        panic!()
    };
    assert!(msg.text.ends_with("👩‍💻!hello"), "{}", msg.text);
}

#[test]
fn scrollbar_commit_message_modal_hash_wheel_and_wrapped_message_dialog_editing() {
    use crate::dialogs::{Dialog, MessageDialog};
    use crate::hit_test::HitTarget;
    use crate::widgets::scrollbar::ScrollTarget;

    let mut ts = TestSession::with_snapshot(super::snapshot());
    let head = ts.state().repo_snapshot.as_ref().unwrap().commits[0].oid;
    let short_ref = head.short();
    let msg: String = (0..40)
        .map(|i| format!("Line {i}: references {short_ref} in commit body"))
        .collect::<Vec<_>>()
        .join("\n");
    ts.state_mut().modal_stack.push(ModalLayer::CommitMessage {
        oid: head,
        subject: "Commit with refs".into(),
        message: msg.into(),
        scroll: crate::app::ScrollViewport::new(),
    });
    ts.render(100, 20);
    let hash_hit = ts.region_of(|t| matches!(t, HitTarget::DetailsCommitHash { .. }));
    ts.send_mouse(MouseEventKind::ScrollDown, hash_hit.x, hash_hit.y);
    assert!(
        ts.state()
            .modal_stack
            .commit_message_scroll()
            .unwrap()
            .offset()
            > 0,
        "wheel over hash link inside CommitMessageModal must scroll the modal"
    );
    assert_eq!(
        ts.state().log.details.details_scroll.offset(),
        0,
        "wheel inside CommitMessageModal must not leak to underlying LogDetails"
    );
    ts.dispatch(Action::PopModal);

    // Long single-line MessageDialog with CJK text: typing at the end keeps the
    // cursor on a visible wrapped row instead of jumping back to row 0.
    let long_single_line = "中文长文本测试内容".repeat(45);
    let mut dlg = MessageDialog::new(
        "Edit message",
        long_single_line,
        crate::dialogs::MessageIntent::RewordHead,
    );
    dlg.cursor = dlg.text.chars().count();
    ts.dispatch(Action::OpenDialog(Box::new(Dialog::Message(dlg))));
    ts.render(60, 14);
    let bar = ts
        .state()
        .hit_registry
        .scrollbar(ScrollTarget::Message)
        .expect("wrapped single-line message overflows");
    assert!(
        bar.offset > 0,
        "cursor at end of wrapped line must stay scrolled down"
    );
    ts.send_key(KeyCode::Char('!'), KeyModifiers::NONE);
    ts.render(60, 14);
    let bar_after = ts
        .state()
        .hit_registry
        .scrollbar(ScrollTarget::Message)
        .unwrap();
    assert_eq!(
        bar_after.offset, bar_after.max_scroll,
        "typing after wrapping must keep cursor visible at bottom instead of jumping to 0"
    );
}

#[test]
fn console_overscroll_clamps_reverses_and_resizes_cleanly() {
    let mut ts = TestSession::new(super::test_state(".".into()));
    ts.state_mut().console.push_started(GitConsoleEntry {
        id: 1,
        started_at: Local::now(),
        duration_ms: Some(12),
        command_line: "git pull".into(),
        output_lines: (0..120)
            .map(|i| ConsoleLine {
                stream: ConsoleStream::Stdout,
                text: format!("create mode 100644 file_{i}.rs"),
            })
            .collect(),
        exit_code: Some(0),
    });
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));

    let _ = ts.render(120, 30);
    let max_scroll = ts
        .state()
        .console
        .output_viewport()
        .max_scroll()
        .expect("console bound recorded");
    assert!(max_scroll > 0);

    for _ in 0..100 {
        ts.dispatch(Action::ScrollConsoleOutput(3));
    }
    assert_eq!(ts.state().console.output_scroll(), max_scroll);

    ts.dispatch(Action::ScrollConsoleOutput(-3));
    assert_eq!(
        ts.state().console.output_scroll(),
        max_scroll.saturating_sub(3)
    );

    ts.dispatch(Action::ScrollConsoleOutput(isize::MAX / 2));
    assert_eq!(ts.state().console.output_scroll(), max_scroll);
    let _ = ts.render(120, 50);
    let taller_max_scroll = ts
        .state()
        .console
        .output_viewport()
        .max_scroll()
        .expect("taller bound recorded");
    assert!(taller_max_scroll < max_scroll);
    assert_eq!(ts.state().console.output_scroll(), taller_max_scroll);
}

#[test]
fn log_diff_double_goto_bottom_no_overflow_and_reverses_immediately() {
    let oid = super::oid_n(1);
    let snap = (*super::make_snapshot(
        PathBuf::from("."),
        vec![super::make_commit(1, vec![], "feat: sample")],
    ))
    .clone();
    let mut ts = TestSession::with_snapshot(snap);
    ts.advance_by(Duration::from_millis(35));

    let key = jbgit_core::DetailsKey::single(oid);
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: jbgit_core::RequestSlotId::LogCommitDetails,
        bundle: Arc::new(jbgit_core::CommitChangesBundle {
            key: key.clone(),
            details: vec![super::make_details(oid, vec![], "feat: sample")],
            changes: vec![FileChange {
                path: "lib.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
                additions: 60,
                deletions: 0,
                is_binary: false,
                exists_in_workdir: true,
                old_oid: None,
                new_oid: None,
            }],
        }),
        epoch: 1,
    });
    ts.dispatch(Action::ToggleDiffPreview);
    ts.advance_by(Duration::from_millis(35));
    let diff_key = FileDiffKey {
        details: key,
        path: "lib.rs".into(),
        old_path: None,
        context: ts.state().log.details.diff.context,
        whitespace: ts.state().log.details.diff.whitespace,
    };
    let lines: Vec<DiffLine> = (0..80)
        .map(|i| DiffLine {
            kind: DiffLineKind::Added,
            old_lineno: None,
            new_lineno: Some(i + 1),
            text: format!("line {i}"),
            word_ranges: Vec::new(),
        })
        .collect();
    ts.deliver_engine_event(EngineEvent::FileDiffLoaded {
        slot: jbgit_core::RequestSlotId::LogFileDiff,
        diff: Arc::new(FileDiff {
            key: diff_key,
            hunks: vec![DiffHunk {
                header: "@@ -0,0 +1,80 @@".into(),
                lines,
            }],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        }),
        epoch: 1,
    });
    ts.dispatch(Action::FocusPane(PaneId::LogDetailsDiff));

    let _ = ts.render(120, 30);
    let max_scroll = ts
        .state()
        .log
        .details
        .diff
        .scroll
        .max_scroll()
        .expect("log_diff bound recorded");
    assert!(max_scroll > 0);
    let bar = ts.region_of(|t| {
        matches!(
            t,
            crate::hit_test::HitTarget::Scrollbar(
                crate::widgets::scrollbar::ScrollTarget::Pane(crate::app::ScrollPane::LogDiff),
                _
            )
        )
    });
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        bar.x,
        bar.bottom() - 1,
    );
    ts.send_mouse(
        MouseEventKind::Up(MouseButton::Left),
        bar.x,
        bar.bottom() - 1,
    );
    assert_eq!(ts.state().log.details.diff.scroll.offset(), max_scroll);
    let buf = ts.render(120, 30);
    assert_eq!(buf[(bar.x, bar.bottom() - 1)].symbol(), "┃");
    ts.send_mouse(MouseEventKind::ScrollUp, bar.x, bar.y);
    assert_eq!(
        ts.state().log.details.diff.scroll.offset(),
        max_scroll.saturating_sub(3)
    );

    ts.dispatch(Action::DiffScroll(
        crate::app::DiffScope::Log,
        isize::MAX / 2,
    ));
    ts.dispatch(Action::DiffScroll(
        crate::app::DiffScope::Log,
        isize::MAX / 2,
    ));
    assert_eq!(ts.state().log.details.diff.scroll.offset(), max_scroll);

    ts.dispatch(Action::DiffScroll(crate::app::DiffScope::Log, -1));
    assert_eq!(ts.state().log.details.diff.scroll.offset(), max_scroll - 1);
}

#[test]
fn console_output_detail_navigation_keys_work() {
    let mut ts = TestSession::new(super::test_state(".".into()));
    ts.state_mut().console.push_started(GitConsoleEntry {
        id: 1,
        started_at: Local::now(),
        duration_ms: Some(10),
        command_line: "git log".into(),
        output_lines: (0..100)
            .map(|i| ConsoleLine {
                stream: ConsoleStream::Stdout,
                text: format!("commit {i}"),
            })
            .collect(),
        exit_code: Some(0),
    });
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    ts.dispatch(Action::FocusPane(PaneId::ConsoleOutputDetail));

    let _ = ts.render(120, 30);
    let vp = ts.state().console.output_viewport();
    let viewport_h = vp.viewport_height().expect("console viewport recorded");
    let max_scroll = vp.max_scroll().expect("console bound recorded");
    assert!(viewport_h > 10);
    assert!(max_scroll > viewport_h);

    ts.send_key(KeyCode::PageDown, KeyModifiers::NONE);
    let expected_page = viewport_h.saturating_sub(1);
    assert_eq!(ts.state().console.output_scroll(), expected_page);

    ts.send_key(KeyCode::PageUp, KeyModifiers::NONE);
    assert_eq!(ts.state().console.output_scroll(), 0);

    ts.send_key(KeyCode::Char('d'), KeyModifiers::CONTROL);
    let expected_half = (viewport_h / 2).max(1);
    assert_eq!(ts.state().console.output_scroll(), expected_half);
    ts.send_key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    assert_eq!(ts.state().console.output_scroll(), 0);

    ts.send_key(KeyCode::Char('G'), KeyModifiers::SHIFT);
    assert_eq!(ts.state().console.output_scroll(), max_scroll);
    ts.send_key(KeyCode::Char('g'), KeyModifiers::NONE);
    assert_eq!(ts.state().console.output_scroll(), 0);

    ts.send_key(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(ts.state().console.output_scroll(), max_scroll);
    ts.send_key(KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(ts.state().console.output_scroll(), 0);

    let unbind_g: crate::config::KeymapConfigOverlay =
        toml::from_str("[console]\nprepend_keymap = [{ on = [\"g\"], run = \"noop\" }]\n").unwrap();
    ts.state_mut().config.keymap.merge_overlay(&unbind_g);
    ts.send_key(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(ts.state().console.output_scroll(), max_scroll);
    ts.send_key(KeyCode::Char('g'), KeyModifiers::NONE);
    assert_eq!(ts.state().console.output_scroll(), max_scroll);
}

#[test]
fn commit_editor_click_cancels_selection_and_places_caret_at_wide_glyph() {
    use crate::hit_test::HitTarget;

    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    ts.dispatch(Action::CommitEditorPaste("a目标z".into()));
    ts.send_key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    let buf = ts.render(140, 50);
    let rect = ts.region_of(|t| matches!(t, HitTarget::CommitEditorArea));
    assert_eq!(buf[(rect.x + 4, rect.y + 1)].symbol(), "标");
    // Click the trailing cell of 标. Insertion must keep the entire draft.
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        rect.x + 5,
        rect.y + 1,
    );
    assert!(!ts.state().stage_workbench.editor().selected_all);
    ts.send_key(KeyCode::Char('X'), KeyModifiers::NONE);
    assert_eq!(ts.state().stage_workbench.editor().text(), "a目X标z");
    ts.send_key(KeyCode::Char('z'), KeyModifiers::CONTROL);
    let editor = ts.state().stage_workbench.editor();
    assert_eq!(editor.text(), "a目标z");
    assert_eq!(editor.cursor_col, 2);

    // A plain click transfers focus from author input and targets the body.
    ts.dispatch(Action::CommitFocusAuthorInput);
    let _ = ts.render(140, 50);
    let rect = ts.region_of(|t| matches!(t, HitTarget::CommitEditorArea));
    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        rect.x + 2,
        rect.y + 1,
    );
    assert!(!ts.state().stage_workbench.editing_author());
    assert_eq!(ts.state().focused_pane, PaneId::CommitMessageEditor);
    ts.send_key(KeyCode::Char('Y'), KeyModifiers::NONE);
    assert_eq!(ts.state().stage_workbench.editor().text(), "aY目标z");
    assert!(ts.take_git_ops().is_empty());
}

#[test]
fn commit_editor_scrollbar_browses_without_moving_caret_or_changing_focus() {
    use crate::hit_test::HitTarget;

    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitChangesTree));
    let draft = format!("标题\n\n{}尾", "正文\n".repeat(40));
    ts.dispatch(Action::CommitEditorPaste(draft.clone()));
    let buf = ts.render(140, 50);
    let area = ts.region_of(|t| matches!(t, HitTarget::CommitEditorArea));
    let bar = ts.region_of(|t| {
        matches!(
            t,
            HitTarget::Scrollbar(crate::widgets::scrollbar::ScrollTarget::CommitEditor, _)
        )
    });
    assert_eq!(
        bar,
        Rect::new(area.right() - 1, area.y + 1, 1, area.height - 1)
    );
    let bottom = bar.bottom() - 1;
    assert_eq!(buf[(bar.x, bottom)].symbol(), "┃");
    assert_eq!(buf[(bar.x, bar.y)].symbol(), "│");
    assert_eq!(buf[(area.x + 1, bottom)].symbol(), "尾");
    let max = 43 - usize::from(bar.height);
    ts.send_mouse(MouseEventKind::ScrollUp, area.x + 1, bottom);
    let _ = ts.render(140, 50);
    assert_eq!(ts.state().stage_workbench.editor().scroll_row, max - 3);
    ts.send_mouse(MouseEventKind::ScrollDown, bar.x, bar.y);
    let _ = ts.render(140, 50);
    assert_eq!(ts.state().stage_workbench.editor().scroll_row, max);
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), bar.x, bottom);
    ts.send_mouse(MouseEventKind::Drag(MouseButton::Left), bar.x, bar.y);
    ts.send_mouse(MouseEventKind::Up(MouseButton::Left), bar.x, bar.y);
    let buf = ts.render(140, 50);
    assert_eq!(buf[(bar.x, bar.y)].symbol(), "┃");
    assert_eq!(buf[(area.x + 1, bar.y)].symbol(), "标");
    assert_eq!(ts.state().focused_pane, PaneId::CommitChangesTree);
    let editor = ts.state().stage_workbench.editor();
    assert_eq!(editor.scroll_row, 0);
    assert_eq!((editor.cursor_line, editor.cursor_col), (42, 1));
    assert_eq!(editor.text(), draft);
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), bar.x, bottom);
    ts.send_mouse(MouseEventKind::Up(MouseButton::Left), bar.x, bottom);
    assert_eq!(ts.state().stage_workbench.editor().scroll_row, max);
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    for _ in 0..20 {
        ts.send_mouse(MouseEventKind::ScrollUp, bar.x, bar.y);
    }
    let _ = ts.render(120, 40);
    assert_eq!(ts.state().stage_workbench.editor().scroll_row, 0);
    ts.send_key(KeyCode::Char('!'), KeyModifiers::NONE);
    let buf = ts.render(140, 50);
    assert_eq!(
        ts.state().stage_workbench.editor().text(),
        format!("{draft}!")
    );
    assert_eq!(buf[(area.x + 3, bottom)].symbol(), "!");
    assert_eq!(buf[(bar.x, bottom)].symbol(), "┃");
    ts.dispatch(Action::CommitEditorSelectAll);
    ts.dispatch(Action::CommitEditorPaste("short".into()));
    let buf = ts.render(140, 50);
    assert_eq!(buf[(bar.x, bottom)].symbol(), " ");
    assert_eq!(ts.state().stage_workbench.editor().scroll_row, 0);
}

#[test]
fn commit_editor_click_and_arrows_follow_wrapped_scrolled_rows() {
    use crate::hit_test::HitTarget;

    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    let _ = ts.render(140, 50);
    let rect = ts.region_of(|t| matches!(t, HitTarget::CommitEditorArea));
    // The overflowing draft reserves a column for the scrollbar.
    let width = usize::from(rect.width - 3);
    let height = usize::from(rect.height - 1);
    let draft = "x".repeat(width * (height + 1) + 3);
    ts.dispatch(Action::CommitEditorPaste(draft.clone()));
    let _ = ts.render(140, 50);
    assert_eq!(ts.state().stage_workbench.editor().scroll_row, 2);

    ts.send_mouse(
        MouseEventKind::Down(MouseButton::Left),
        rect.x + 3,
        rect.y + 1,
    );
    assert_eq!(
        ts.state().stage_workbench.editor().cursor_col,
        width * 2 + 2
    );
    ts.send_key(KeyCode::Up, KeyModifiers::NONE);
    let editor = ts.state().stage_workbench.editor();
    assert_eq!((editor.scroll_row, editor.cursor_col), (1, width + 2));
    ts.send_key(KeyCode::Down, KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let editor = ts.state().stage_workbench.editor();
    assert_eq!(editor.lines[0].len(), width * 2 + 2);
    assert_eq!((editor.cursor_line, editor.cursor_col), (1, 0));
    ts.send_key(KeyCode::Char('z'), KeyModifiers::CONTROL);
    let editor = ts.state().stage_workbench.editor();
    assert_eq!(editor.text(), draft);
    assert_eq!(editor.cursor_col, width * 2 + 2);
}

#[test]
fn test_split_editor_command_quotes_and_windows_paths() {
    assert_eq!(
        split_editor_command("nvim"),
        Some(("nvim".to_string(), vec![]))
    );
    assert_eq!(
        split_editor_command("code --wait --reuse-window"),
        Some((
            "code".to_string(),
            vec!["--wait".to_string(), "--reuse-window".to_string()],
        ))
    );
    assert_eq!(
        split_editor_command("\"C:\\Program Files\\Microsoft VS Code\\Code.exe\" --wait"),
        Some((
            "C:\\Program Files\\Microsoft VS Code\\Code.exe".to_string(),
            vec!["--wait".to_string()],
        ))
    );
    assert_eq!(
        split_editor_command("'/Applications/Sublime Text/subl' -w"),
        Some((
            "/Applications/Sublime Text/subl".to_string(),
            vec!["-w".to_string()],
        ))
    );
    assert_eq!(split_editor_command("   "), None);
    assert_eq!(split_editor_command("\"\""), None);
}

#[test]
fn test_resolve_editor_command_priority() {
    let resolved = resolve_editor_command_with(|k| match k {
        "GIT_EDITOR" => Some("nano -w".to_string()),
        "VISUAL" => Some("code --wait".to_string()),
        "EDITOR" => Some("vi".to_string()),
        _ => None,
    });
    assert_eq!(resolved, ("nano".to_string(), vec!["-w".to_string()]));

    let resolved_visual = resolve_editor_command_with(|k| match k {
        "GIT_EDITOR" => Some("   ".to_string()),
        "VISUAL" => Some("code --wait".to_string()),
        "EDITOR" => Some("vi".to_string()),
        _ => None,
    });
    assert_eq!(
        resolved_visual,
        ("code".to_string(), vec!["--wait".to_string()])
    );

    let fallback = resolve_editor_command_with(|_| None);
    let expected_bin = if cfg!(windows) { "notepad" } else { "vi" };
    assert_eq!(fallback, (expected_bin.to_string(), vec![]));
}

#[test]
fn test_handle_external_editor_effects_noop_and_disabled() {
    assert!(is_external_editor_disabled_val(Some("1")));
    assert!(is_external_editor_disabled_val(Some(" TRUE ")));
    assert!(is_external_editor_disabled_val(Some("yes")));
    assert!(!is_external_editor_disabled_val(Some("0")));
    assert!(!is_external_editor_disabled_val(None));

    let mut state = AppState::new_with_config(
        PathBuf::from("."),
        None,
        crate::config::AppConfig::load_defaults(),
    );
    let mut term_guard = None;
    let expected_disabled = state.i18n.t("toast.external_editor_disabled").to_string();

    let refresh = handle_external_editor_effects_with(
        &[Effect::OpenExternalEditorMessage],
        &mut state,
        &mut term_guard,
        true,
        || (":".to_string(), vec![]),
    );
    assert!(!refresh);
    assert_eq!(
        state.status_notice.as_deref(),
        Some(expected_disabled.as_str())
    );

    state.status_notice = None;
    let refresh = handle_external_editor_effects_with(
        &[Effect::OpenExternalEditorFile("README.md".to_string())],
        &mut state,
        &mut term_guard,
        true,
        || (":".to_string(), vec![]),
    );
    assert!(!refresh);
    assert_eq!(
        state.status_notice.as_deref(),
        Some(expected_disabled.as_str())
    );

    state.status_notice = None;
    state
        .stage_workbench
        .editor_mut_for_test()
        .set_text("feat: keep message");
    let refresh = handle_external_editor_effects_with(
        &[
            Effect::OpenExternalEditorMessage,
            Effect::OpenExternalEditorFile("README.md".to_string()),
        ],
        &mut state,
        &mut term_guard,
        false,
        || (":".to_string(), vec![]),
    );
    assert!(refresh);
    assert_eq!(state.status_notice, None);
    assert_eq!(state.stage_workbench.editor().text(), "feat: keep message");
}

#[test]
fn commit_tab_diff_lru_cache_invalidation_debounce_and_effect_coalescing() {
    let mut ts = TestSession::new(super::test_state(".".into()));
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::StageToggleGroupByDir);

    let status = Arc::new(StageStatusSnapshot {
        unstaged: vec![
            StageEntry {
                path: "a.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
            },
            StageEntry {
                path: "b.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
            },
        ],
        ..Default::default()
    });
    let _ = ts.take_requests();
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded { status, epoch: 1 });
    let reqs = ts.take_requests();
    assert!(reqs.iter().any(|(r, _)| matches!(
        r,
        TaskRequest::LoadStageFileDiff { key } if key.path == "a.rs"
    )));

    let make_stage_diff = |path: &str| {
        let vcs = b"fn x() {\n    let a = 1;\n}\n";
        let staged = b"fn x() {\n    let a = 1;\n}\n";
        let local = b"fn x() {\n    let a = 2;\n}\n";
        let tracker = jbgit_core::StageLineTracker::new(vcs, staged, local);
        let (hunks, is_truncated) =
            tracker.build_interactive_hunks(false, DiffContext::Three, 20_000);
        Arc::new(ThreeDocStageDiff {
            key: StageDiffKey {
                path: path.into(),
                old_path: None,
                side: StageDiffSide::Unstaged,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            vcs_exists: true,
            staged_exists: true,
            local_exists: true,
            vcs_bytes: vcs.to_vec(),
            staged_bytes: staged.to_vec(),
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

    ts.dispatch(Action::SelectCommitStageRow(1));
    let _ = ts.take_requests();
    for step in 0..20 {
        let delta = if step % 2 == 0 { 1 } else { -1 };
        ts.dispatch(Action::ScrollCommitStage(delta));
        assert!(
            ts.take_requests().is_empty(),
            "keyboard scroll must debounce stage diff request"
        );
    }
    ts.dispatch(Action::ScrollCommitStage(1));
    assert!(ts.take_requests().is_empty());
    assert!(ts.state().stage_workbench.has_pending_diff_for_test());

    ts.advance_by(crate::log_view::DETAILS_DEBOUNCE + Duration::from_millis(5));
    let flushed = ts.take_requests();
    assert!(matches!(
        &flushed[..],
        [(TaskRequest::LoadStageFileDiff { key }, _)] if key.path == "b.rs"
    ));

    ts.dispatch(Action::SelectCommitStageRow(1));
    let epoch_a = ts
        .state()
        .request_slots
        .latest(jbgit_core::RequestSlotId::StageFileDiff);
    ts.deliver_engine_event(EngineEvent::StageFileDiffLoaded {
        diff: make_stage_diff("a.rs"),
        epoch: epoch_a,
    });
    ts.dispatch(Action::SelectCommitStageRow(2));
    let epoch_b = ts
        .state()
        .request_slots
        .latest(jbgit_core::RequestSlotId::StageFileDiff);
    ts.deliver_engine_event(EngineEvent::StageFileDiffLoaded {
        diff: make_stage_diff("b.rs"),
        epoch: epoch_b,
    });

    let _ = ts.take_requests();
    ts.dispatch(Action::SelectCommitStageRow(1));
    assert!(
        !ts.take_requests()
            .iter()
            .any(|(r, _)| matches!(r, TaskRequest::LoadStageFileDiff { .. }))
    );
    assert_eq!(
        ts.state()
            .stage_workbench
            .current_diff()
            .map(|d| d.key.path.as_str()),
        Some("a.rs")
    );

    ts.state_mut().stage_workbench.set_diff_cursor_for_test(1);
    ts.dispatch(Action::StageDiffStageSelection);
    let key_a = StageDiffKey {
        path: "a.rs".into(),
        old_path: None,
        side: StageDiffSide::Unstaged,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    };
    let key_b = StageDiffKey {
        path: "b.rs".into(),
        old_path: None,
        side: StageDiffSide::Unstaged,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    };
    assert!(!ts.state().stage_workbench.diff_cache_contains(&key_a));
    assert!(ts.state().stage_workbench.diff_cache_contains(&key_b));

    let mut raw = Vec::new();
    for i in 0..10 {
        raw.push(Effect::RequestStageFileDiff(StageDiffKey {
            path: format!("f{i}.rs"),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        }));
    }
    raw.push(Effect::CopyToClipboard("keep-me".into()));
    let coalesced = crate::coalesce_effects(raw);
    assert_eq!(coalesced.len(), 2);
    assert!(matches!(
        &coalesced[0],
        Effect::RequestStageFileDiff(k) if k.path == "f9.rs"
    ));
    assert!(matches!(
        &coalesced[1],
        Effect::CopyToClipboard(s) if s == "keep-me"
    ));

    ts.dispatch(Action::SelectCommitStageRow(2));
    assert!(ts.state().stage_workbench.diff_cache_contains(&key_b));
    let same_status = Arc::clone(ts.state().stage_workbench.status().unwrap());
    let _ = ts.take_requests();
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new((*same_status).clone()),
        epoch: 4,
    });
    assert!(
        !ts.state().stage_workbench.diff_cache_contains(&key_b),
        "identical StageStatusLoaded must still invalidate cached diffs after external edits"
    );
    let reload_reqs = ts.take_requests();
    assert!(reload_reqs.iter().any(|(r, _)| matches!(
        r,
        TaskRequest::LoadStageFileDiff { key } if key.path == "b.rs"
    )));
}

#[test]
fn commit_tab_diff_preview_keeps_stale_diff_across_reloads_without_loading_flicker() {
    let mut ts = TestSession::new(super::test_state(".".into()));
    ts.host.defer_async_jobs = true;
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::StageToggleGroupByDir);

    let make_stage_diff = |path: &str, local_body: &[u8]| {
        let vcs = b"fn x() {\n    let a = 1;\n    let b = 2;\n}\n";
        let staged = b"fn x() {\n    let a = 1;\n    let b = 2;\n}\n";
        let tracker = jbgit_core::StageLineTracker::new(vcs, staged, local_body);
        let (hunks, is_truncated) =
            tracker.build_interactive_hunks(false, DiffContext::Three, 20_000);
        Arc::new(ThreeDocStageDiff {
            key: StageDiffKey {
                path: path.into(),
                old_path: None,
                side: StageDiffSide::Unstaged,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            vcs_exists: true,
            staged_exists: true,
            local_exists: true,
            vcs_bytes: vcs.to_vec(),
            staged_bytes: staged.to_vec(),
            local_bytes: local_body.to_vec(),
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

    let status1 = Arc::new(StageStatusSnapshot {
        unstaged: vec![
            StageEntry {
                path: "a.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
            },
            StageEntry {
                path: "b.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
            },
        ],
        ..Default::default()
    });
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::clone(&status1),
        epoch: 1,
    });
    let ep_diff1 = ts
        .state()
        .request_slots
        .latest(jbgit_core::RequestSlotId::StageFileDiff);
    let diff_a_v1 = make_stage_diff("a.rs", b"fn x() {\n    let a = 99;\n    let b = 2;\n}\n");
    ts.deliver_engine_event(EngineEvent::StageFileDiffLoaded {
        diff: Arc::clone(&diff_a_v1),
        epoch: ep_diff1,
    });
    for job in std::mem::take(&mut ts.host.pending_syntax) {
        if let Some(ev) = job.run() {
            ts.deliver_ui_async(ev);
        }
    }
    assert!(ts.state().stage_workbench.diff_syntax().is_some());

    // Scroll/move diff cursor on a.rs before reload.
    ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    ts.dispatch(Action::StageDiffMoveCursor(2));
    let cursor_before_reload = ts.state().stage_workbench.diff_cursor_row();
    assert!(cursor_before_reload > 0);
    let _ = ts.take_requests();

    // 1. Changed StageStatusLoaded (b.rs staged, a.rs still unstaged) must keep
    //    a.rs diff + syntax + cursor visible while requesting a fresh StageFileDiff.
    let status2 = Arc::new(StageStatusSnapshot {
        staged: vec![StageEntry {
            path: "b.rs".into(),
            old_path: None,
            kind: FileStatusKind::Modified,
        }],
        unstaged: vec![StageEntry {
            path: "a.rs".into(),
            old_path: None,
            kind: FileStatusKind::Modified,
        }],
        ..Default::default()
    });
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: status2,
        epoch: 2,
    });
    assert!(ts.state().stage_workbench.is_current_diff_stale_for_test());
    assert!(ts.state().stage_workbench.current_diff().is_some());
    assert!(ts.state().stage_workbench.diff_syntax().is_some());
    assert_eq!(
        ts.state().stage_workbench.diff_cursor_row(),
        cursor_before_reload,
        "scroll/cursor in unchanged selected file must survive status reload"
    );
    let mid_screen = super::screen_text(&ts.render(120, 30));
    assert!(
        !mid_screen.contains("Loading three-document diff"),
        "commit diff preview must not flash loading text during reload:\n{mid_screen}"
    );
    assert!(
        mid_screen.contains("let a = 99;"),
        "previous diff must remain visible during reload:\n{mid_screen}"
    );
    assert!(ts.take_requests().iter().any(|(r, _)| matches!(
        r,
        TaskRequest::LoadStageFileDiff { key } if key.path == "a.rs"
    )));

    // Double-staging while diff is stale must be ignored until fresh diff loads.
    ts.dispatch(Action::StageDiffStageSelection);
    assert!(
        !ts.take_requests()
            .iter()
            .any(|(r, _)| matches!(r, TaskRequest::ApplyStageBuffer { .. })),
        "partial stage mutation must wait until stale diff finishes reloading"
    );

    // Identical reloaded diff reuses existing syntax highlight without re-scheduling syntect.
    ts.host.pending_syntax.clear();
    let ep_diff2 = ts
        .state()
        .request_slots
        .latest(jbgit_core::RequestSlotId::StageFileDiff);
    ts.deliver_engine_event(EngineEvent::StageFileDiffLoaded {
        diff: make_stage_diff("a.rs", b"fn x() {\n    let a = 99;\n    let b = 2;\n}\n"),
        epoch: ep_diff2,
    });
    assert!(!ts.state().stage_workbench.is_current_diff_stale_for_test());
    assert!(ts.state().stage_workbench.diff_syntax().is_some());
    assert!(
        ts.host.pending_syntax.is_empty(),
        "identical reloaded diff should reuse previous syntax highlight"
    );

    // 2. Partial stage invalidation keeps diff visible while ApplyStageBuffer is in flight,
    //    and an updated StageFileDiffLoaded replaces it and schedules fresh syntax.
    let _ = ts.take_requests();
    ts.dispatch(Action::StageDiffStageSelection);
    assert!(ts.take_requests().iter().any(|(r, _)| matches!(
        r,
        TaskRequest::ApplyStageBuffer { path, .. } if path == "a.rs"
    )));
    assert!(ts.state().stage_workbench.is_current_diff_stale_for_test());
    let mid_stage_screen = super::screen_text(&ts.render(120, 30));
    assert!(
        !mid_stage_screen.contains("Loading three-document diff")
            && mid_stage_screen.contains("let a = 99;"),
        "partial stage reload must keep stale diff visible:\n{mid_stage_screen}"
    );

    // Simulate updated diff arriving from the worker.
    let ep_diff3 = ts
        .state()
        .request_slots
        .latest(jbgit_core::RequestSlotId::StageFileDiff);
    ts.deliver_engine_event(EngineEvent::StageFileDiffLoaded {
        diff: make_stage_diff("a.rs", b"fn x() {\n    let a = 123;\n    let b = 2;\n}\n"),
        epoch: ep_diff3,
    });
    assert!(!ts.state().stage_workbench.is_current_diff_stale_for_test());
    assert!(
        !ts.host.pending_syntax.is_empty(),
        "changed diff content must schedule fresh syntax highlight"
    );
    let updated_screen = super::screen_text(&ts.render(120, 30));
    assert!(updated_screen.contains("let a = 123;"), "{updated_screen}");

    // 3. Cycling context on the same file/side keeps the prior diff visible while loading.
    ts.dispatch(Action::DiffCycleContext(crate::app::DiffScope::Stage));
    assert!(ts.state().stage_workbench.is_current_diff_stale_for_test());
    assert!(ts.state().stage_workbench.current_diff().is_some());

    // 4. Clearing all changes from status clears current_diff cleanly (no ghost diff).
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot::default()),
        epoch: 3,
    });
    assert!(ts.state().stage_workbench.current_diff().is_none());
    assert!(!ts.state().stage_workbench.is_current_diff_stale_for_test());
}

#[tokio::test]
async fn coalescing_event_stream_does_not_poison_single_flight_waker() {
    struct SharedQueue {
        events: Mutex<VecDeque<Event>>,
        available: Condvar,
        shutdown: AtomicBool,
    }

    struct SingleFlightEventStream {
        queue: Arc<SharedQueue>,
        stream_wake_task_executed: Arc<AtomicBool>,
        task_tx: mpsc::SyncSender<Waker>,
    }

    impl SingleFlightEventStream {
        fn new() -> (Self, Arc<SharedQueue>) {
            let queue = Arc::new(SharedQueue {
                events: Mutex::new(VecDeque::new()),
                available: Condvar::new(),
                shutdown: AtomicBool::new(false),
            });
            let executed = Arc::new(AtomicBool::new(false));
            let (task_tx, task_rx) = mpsc::sync_channel::<Waker>(1);
            let q_bg = Arc::clone(&queue);
            let exec_bg = Arc::clone(&executed);
            std::thread::spawn(move || {
                while let Ok(waker) = task_rx.recv() {
                    {
                        let mut guard = q_bg.events.lock().unwrap();
                        while guard.is_empty() && !q_bg.shutdown.load(Ordering::SeqCst) {
                            guard = q_bg.available.wait(guard).unwrap();
                        }
                    }
                    exec_bg.store(false, Ordering::SeqCst);
                    waker.wake();
                }
            });
            (
                Self {
                    queue: Arc::clone(&queue),
                    stream_wake_task_executed: executed,
                    task_tx,
                },
                queue,
            )
        }
    }

    impl Drop for SingleFlightEventStream {
        fn drop(&mut self) {
            self.queue.shutdown.store(true, Ordering::SeqCst);
            self.queue.available.notify_all();
        }
    }

    impl futures::Stream for SingleFlightEventStream {
        type Item = std::io::Result<Event>;

        fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            if let Some(ev) = self.queue.events.lock().unwrap().pop_front() {
                return Poll::Ready(Some(Ok(ev)));
            }
            if !self
                .stream_wake_task_executed
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .unwrap_or_else(|x| x)
            {
                let _ = self.task_tx.send(cx.waker().clone());
            }
            Poll::Pending
        }
    }

    let push_key = |q: &Arc<SharedQueue>, ch: char| {
        q.events.lock().unwrap().push_back(Event::Key(KeyEvent::new(
            KeyCode::Char(ch),
            KeyModifiers::NONE,
        )));
        q.available.notify_all();
    };

    let (mut stream, queue) = SingleFlightEventStream::new();

    push_key(&queue, 'j');
    push_key(&queue, 'k');

    let q_later = Arc::clone(&queue);
    let loop_task = tokio::spawn(async move {
        let mut received = Vec::new();
        tokio::select! {
            Some(Ok(Event::Key(k))) = stream.next() => received.push(k.code),
        }
        for _ in 1..crate::MAX_COALESCE_EVENTS {
            match crate::poll_stream_ready(&mut stream).await {
                Some(Some(Ok(Event::Key(k)))) => received.push(k.code),
                Some(_) => break,
                None => break,
            }
        }
        assert_eq!(received, vec![KeyCode::Char('j'), KeyCode::Char('k')]);

        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            q_later
                .events
                .lock()
                .unwrap()
                .push_back(Event::Key(KeyEvent::new(
                    KeyCode::Char('q'),
                    KeyModifiers::NONE,
                )));
            q_later.available.notify_all();
        });

        stream.next().await
    });

    let next_ev = tokio::time::timeout(Duration::from_millis(300), loop_task)
        .await
        .expect("EventStream must not hang after non-blocking coalescing poll")
        .unwrap();
    assert!(matches!(
        next_ev,
        Some(Ok(Event::Key(k))) if k.code == KeyCode::Char('q')
    ));
}

#[test]
fn cross_consumer_request_slots_coalesce_independently_and_filter_stale_events() {
    use jbgit_core::{
        CommitChangesBundle, ConflictDocument, DetailsKey, DiffContext, FileDiff, FileDiffKey,
        RequestSlotId,
    };

    let mut ts = TestSession::new(super::test_state(".".into()));

    let key_log = FileDiffKey {
        details: DetailsKey::single(Oid::from_bytes([1; 20])),
        path: "log.rs".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    };
    let key_fh = FileDiffKey {
        details: DetailsKey::single(Oid::from_bytes([2; 20])),
        path: "fh.rs".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    };
    let key_stash = FileDiffKey {
        details: DetailsKey::single(Oid::from_bytes([3; 20])),
        path: "stash.rs".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    };

    // Coalescing must preserve sibling consumer requests while collapsing duplicates within one slot.
    let raw = vec![
        Effect::RequestFileDiff {
            slot: RequestSlotId::LogFileDiff,
            key: key_log.clone(),
        },
        Effect::RequestFileDiff {
            slot: RequestSlotId::FileHistoryDiff,
            key: key_fh.clone(),
        },
        Effect::RequestFileDiff {
            slot: RequestSlotId::StashFileDiff,
            key: key_stash.clone(),
        },
        Effect::RequestAmendPreview,
        Effect::LoadConflictDocument("c.rs".into()),
    ];
    let coalesced = crate::coalesce_effects(raw);
    assert_eq!(
        coalesced.len(),
        5,
        "sibling slots must not collapse each other"
    );

    ts.execute_effects(coalesced);
    assert_eq!(ts.engine.recorded_len(), 5);
    assert_eq!(
        ts.state().request_slots.latest(RequestSlotId::LogFileDiff),
        1
    );
    assert_eq!(
        ts.state()
            .request_slots
            .latest(RequestSlotId::FileHistoryDiff),
        1
    );
    assert_eq!(
        ts.state()
            .request_slots
            .latest(RequestSlotId::StashFileDiff),
        1
    );
    assert_eq!(
        ts.state().request_slots.latest(RequestSlotId::AmendPreview),
        1
    );
    assert_eq!(
        ts.state()
            .request_slots
            .latest(RequestSlotId::ConflictDocument),
        1
    );

    // Advance AmendPreview, ConflictDocument, and LogCommitDetails epochs to 2.
    ts.execute_effects(vec![
        Effect::RequestAmendPreview,
        Effect::LoadConflictDocument("c.rs".into()),
        Effect::RequestCommitDetails {
            slot: RequestSlotId::LogCommitDetails,
            key: DetailsKey::single(Oid::from_bytes([9; 20])),
        },
        Effect::RequestCommitDetails {
            slot: RequestSlotId::LogCommitDetails,
            key: DetailsKey::single(Oid::from_bytes([10; 20])),
        },
    ]);

    // Stale CommitDetailsLoaded (epoch 1 < 2) must be ignored.
    let stale_bundle_key = DetailsKey::single(Oid::from_bytes([9; 20]));
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: RequestSlotId::LogCommitDetails,
        bundle: Arc::new(CommitChangesBundle {
            key: stale_bundle_key.clone(),
            details: vec![],
            changes: vec![],
        }),
        epoch: 1,
    });
    assert!(
        ts.state()
            .diff_caches
            .details
            .peek(&stale_bundle_key)
            .is_none(),
        "stale CommitDetailsLoaded must be dropped"
    );

    // Stale AmendPreviewLoaded (epoch 1 < 2) must be ignored.
    ts.deliver_engine_event(EngineEvent::AmendPreviewLoaded {
        preview: Some(AmendCommitPreview {
            short_sha: "old0000".into(),
            message: "stale amend".into(),
            files: vec![],
        }),
        epoch: 1,
    });
    assert!(
        ts.state().stage_workbench.amend_preview().is_none(),
        "stale AmendPreviewLoaded must be dropped"
    );

    // Stale ConflictDocumentLoaded (epoch 1 < 2) must be ignored.
    ts.dispatch(Action::OpenConflictResolver("c.rs".into()));
    let stale_doc = ConflictDocument::parse("c.rs", "stale\n", None, None);
    ts.deliver_engine_event(EngineEvent::ConflictDocumentLoaded {
        doc: stale_doc,
        epoch: 1,
    });
    assert!(
        ts.state()
            .modal_stack
            .conflict_merge()
            .unwrap()
            .doc
            .is_none(),
        "stale ConflictDocumentLoaded must be dropped"
    );

    // Meanwhile LogFileDiff epoch 1 is still current and lands cleanly.
    ts.state_mut().log.details.diff.requested = Some(key_log.clone());
    ts.deliver_engine_event(EngineEvent::FileDiffLoaded {
        slot: RequestSlotId::LogFileDiff,
        diff: Arc::new(FileDiff {
            key: key_log.clone(),
            hunks: vec![],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        }),
        epoch: 1,
    });
    assert!(ts.state().log.details.diff.requested.is_none());
    assert!(ts.state().diff_caches.diffs.peek(&key_log).is_some());
}

#[test]
fn stale_diff_responses_for_same_key_never_overwrite_fresh_state_or_cache() {
    use jbgit_core::{DetailsKey, RequestSlotId};

    let mut ts = TestSession::new(super::test_state(".".into()));
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot {
            unstaged: vec![StageEntry {
                path: "src/foo.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
            }],
            ..Default::default()
        }),
        epoch: 1,
    });
    // First StageFileDiff request -> epoch 1, then mutation triggers epoch 2 for the SAME key!
    ts.dispatch(Action::SelectCommitStageRow(1));
    let _ = ts.take_requests();
    ts.state_mut().stage_workbench.on_git_op_succeeded();
    ts.dispatch(Action::SelectCommitStageRow(1));
    let reqs = ts.take_requests();
    assert_eq!(
        ts.state()
            .request_slots
            .latest(RequestSlotId::StageFileDiff),
        2,
        "{reqs:?}"
    );

    let make_stage_diff = |content: &[u8]| {
        let tracker = jbgit_core::StageLineTracker::new(b"", b"", content);
        let (hunks, is_truncated) =
            tracker.build_interactive_hunks(false, DiffContext::Three, 20_000);
        Arc::new(ThreeDocStageDiff {
            key: StageDiffKey {
                path: "src/foo.rs".into(),
                old_path: None,
                side: StageDiffSide::Unstaged,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            vcs_exists: false,
            staged_exists: false,
            local_exists: true,
            vcs_bytes: Vec::new(),
            staged_bytes: Vec::new(),
            local_bytes: content.to_vec(),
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

    // Fresh epoch 2 arrives first, then stale epoch 1 arrives for the EXACT SAME StageDiffKey.
    ts.deliver_engine_event(EngineEvent::StageFileDiffLoaded {
        diff: make_stage_diff(b"fresh\n"),
        epoch: 2,
    });
    ts.deliver_engine_event(EngineEvent::StageFileDiffLoaded {
        diff: make_stage_diff(b"stale\n"),
        epoch: 1,
    });
    assert_eq!(
        ts.state()
            .stage_workbench
            .current_diff()
            .map(|d| d.local_bytes.as_slice()),
        Some(b"fresh\n".as_slice()),
        "stale epoch 1 StageFileDiffLoaded must not overwrite fresh epoch 2 state"
    );

    // Same invariant for CompareWithLocal FileDiffLoaded: epoch 2 must not be overwritten by epoch 1.
    let target = Oid::from_bytes([0x44; 20]);
    let cmp_key = FileDiffKey {
        details: DetailsKey::compare_with_local(target),
        path: "src/foo.rs".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    };
    ts.state_mut()
        .request_slots
        .note_dispatched(RequestSlotId::LogFileDiff, 2);
    ts.deliver_engine_event(EngineEvent::FileDiffLoaded {
        slot: RequestSlotId::LogFileDiff,
        diff: Arc::new(FileDiff {
            key: cmp_key.clone(),
            hunks: vec![],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        }),
        epoch: 2,
    });
    ts.deliver_engine_event(EngineEvent::FileDiffLoaded {
        slot: RequestSlotId::LogFileDiff,
        diff: Arc::new(FileDiff {
            key: cmp_key.clone(),
            hunks: vec![DiffHunk {
                header: "@@ stale @@".into(),
                lines: Vec::new(),
            }],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        }),
        epoch: 1,
    });
    assert!(
        ts.state()
            .diff_caches
            .peek_diff(&cmp_key)
            .unwrap()
            .hunks
            .is_empty(),
        "stale epoch 1 FileDiffLoaded must not overwrite fresh epoch 2 cache"
    );
}

#[test]
fn conflict_resolver_scroll_clamps_without_dead_zone_and_commit_editor_follows_cursor() {
    use jbgit_core::{
        ConflictDocument, DetailsKey, DiffContext, FileChange, FileDiff, FileDiffKey,
        FileStatusKind, RepoSnapshot, RepositoryState, RequestSlotId, StashEntry,
    };

    let mut ts = TestSession::new(super::test_state(".".into()));

    // 1. 3-Way Conflict Resolver: repeated PageDown clamps at max_scroll; single Up moves up 1 immediately.
    ts.dispatch(Action::OpenConflictResolver("src/conflict.rs".into()));
    let mut raw = String::new();
    for i in 1..=60 {
        raw.push_str(&format!("context line {i}\n"));
    }
    raw.push_str("<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> feat\n");
    let doc = ConflictDocument::parse("src/conflict.rs", &raw, None, None);
    ts.deliver_engine_event(EngineEvent::ConflictDocumentLoaded { doc, epoch: 1 });

    let _ = ts.render(120, 24);
    let max_scroll = ts
        .state()
        .modal_stack
        .conflict_merge()
        .unwrap()
        .scroll
        .max_scroll()
        .expect("conflict_merge bound recorded");
    assert!(max_scroll > 0);

    for _ in 0..20 {
        ts.dispatch(Action::ConflictScroll(10));
    }
    assert_eq!(
        ts.state()
            .modal_stack
            .conflict_merge()
            .unwrap()
            .scroll
            .offset(),
        max_scroll,
        "ConflictScroll must clamp at bottom without overscroll"
    );
    ts.dispatch(Action::ConflictScroll(-1));
    assert_eq!(
        ts.state()
            .modal_stack
            .conflict_merge()
            .unwrap()
            .scroll
            .offset(),
        max_scroll - 1,
        "Single Up after bottom must immediately scroll up 1 line with zero dead-zone"
    );
    ts.dispatch(Action::PopModal);

    // 2. CommitMessageEditor: typing 15 lines in a 5-line viewport keeps cursor inside visible window.
    let ed = ts.state_mut().stage_workbench.editor_mut_for_test();
    ed.bind_viewport(40, 5);
    for i in 1..=15 {
        ed.insert_paste(&format!("line {i}"));
        if i < 15 {
            ed.insert_newline();
        }
        assert!(
            ed.cursor_line >= ed.scroll_row && ed.cursor_line < ed.scroll_row + 5,
            "cursor {} must remain inside [{}..{}) while typing",
            ed.cursor_line,
            ed.scroll_row,
            ed.scroll_row + 5
        );
    }
    assert_eq!(ed.scroll_row, 10);
    for _ in 0..14 {
        ed.move_up();
        assert!(
            ed.cursor_line >= ed.scroll_row && ed.cursor_line < ed.scroll_row + 5,
            "cursor {} must remain inside [{}..{}) while moving up",
            ed.cursor_line,
            ed.scroll_row,
            ed.scroll_row + 5
        );
    }
    assert_eq!(ed.scroll_row, 0);

    // 3. Single global DiffCacheStore: a details+diff loaded in Log is reused with 0 requests in Stash.
    let stash_oid = Oid::from_bytes([0xAB; 20]);
    let details_key = DetailsKey::single(stash_oid);
    let diff_key = FileDiffKey {
        details: details_key.clone(),
        path: "src/shared.rs".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    };
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(RepoSnapshot {
            repo_name: "demo".into(),
            workdir: ".".into(),
            git_dir: ".git".into(),
            common_dir: ".git".into(),
            state: RepositoryState::Clean,
            is_unborn_head: false,
            user_name: None,
            user_email: None,
            recent_branches: vec![],
            stashes: vec![StashEntry {
                index: 0,
                oid: stash_oid,
                message: "On main: cached stash".into(),
                timestamp: 0,
            }],
            ongoing_onto: None,
            bisect: None,
            remotes: Vec::new(),
            worktrees: Vec::new(),
            submodules: Vec::new(),
            has_lfs: false,
            is_shallow: false,
            loaded_limit: 0,
            has_more_commits: false,
            head_branch: Some("main".into()),
            head_oid: Some(stash_oid),
            refs: vec![],
            commits: Default::default(),
        }),
        epoch: 1,
    });
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: RequestSlotId::LogCommitDetails,
        bundle: Arc::new(jbgit_core::CommitChangesBundle {
            key: details_key,
            details: vec![],
            changes: vec![FileChange {
                path: "src/shared.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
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
    ts.deliver_engine_event(EngineEvent::FileDiffLoaded {
        slot: RequestSlotId::LogFileDiff,
        diff: Arc::new(FileDiff {
            key: diff_key,
            hunks: vec![],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        }),
        epoch: 1,
    });
    let _ = ts.take_requests();
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Stash));
    let reqs = ts.take_requests();
    assert!(
        !reqs.iter().any(|(r, _)| matches!(
            r,
            TaskRequest::LoadCommitDetails { .. } | TaskRequest::LoadFileDiff { .. }
        )),
        "Stash must reuse shared DiffCacheStore with zero redundant requests: {reqs:?}"
    );
}

#[test]
fn set_focus_blurs_inline_modes_and_log_navigation_clears_compare_override() {
    use jbgit_core::{CommitSummary, DetailsKey, RepoSnapshot, RepositoryState};

    let c1 = Oid::from_bytes([1u8; 20]);
    let c2 = Oid::from_bytes([2u8; 20]);
    let mut ts = TestSession::with_snapshot(RepoSnapshot {
        repo_name: "demo".into(),
        workdir: ".".into(),
        git_dir: ".git".into(),
        common_dir: ".git".into(),
        state: RepositoryState::Clean,
        is_unborn_head: false,
        user_name: None,
        user_email: None,
        recent_branches: vec![],
        stashes: vec![],
        ongoing_onto: None,
        bisect: None,
        remotes: Vec::new(),
        worktrees: Vec::new(),
        submodules: Vec::new(),
        has_lfs: false,
        is_shallow: false,
        loaded_limit: 0,
        has_more_commits: false,
        head_branch: Some("main".into()),
        head_oid: Some(c2),
        refs: vec![],
        commits: vec![
            CommitSummary {
                oid: c2,
                parents: vec![c1],
                author_name: "A".into(),
                author_email: "a@b".into(),
                timestamp: 2,
                author_timestamp: 2,
                subject: "second".into(),
                body: String::new(),
            },
            CommitSummary {
                oid: c1,
                parents: vec![],
                author_name: "A".into(),
                author_email: "a@b".into(),
                timestamp: 1,
                author_timestamp: 1,
                subject: "first".into(),
                body: String::new(),
            },
        ]
        .into(),
    });

    // Leaving pane/tab automatically blurs inline edit states and zoomed diff.
    ts.state_mut().log.filter.editing_text = true;
    ts.state_mut().log.branches.searching = true;
    ts.dispatch(Action::CommitFocusAuthorInput);
    ts.state_mut().stage_workbench.select_diff_line(3, true);
    ts.state_mut().log.details.diff.zoomed = true;

    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    assert!(!ts.state().log.filter.editing_text);
    assert!(!ts.state().log.branches.searching);
    assert!(!ts.state().stage_workbench.editing_author());
    assert!(ts.state().stage_workbench.visual_anchor_row().is_none());
    assert!(!ts.state().log.details.diff.zoomed);

    // Opening a modal blurs inline editors cleanly too.
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    ts.dispatch(Action::FocusFilterText);
    assert!(ts.state().log.filter.editing_text);
    ts.dispatch(Action::OpenBranchesPopup {
        query: String::new(),
    });
    assert!(!ts.state().log.filter.editing_text);
    ts.dispatch(Action::PopModal);

    // Unified commit-navigation exit clears compare_override & pending_select_path.
    ts.state_mut().log.details.compare_override = Some(DetailsKey::compare_with_local(c2));
    ts.state_mut().log.details.pending_select_path = Some("src/main.rs".into());
    ts.dispatch(Action::ScrollLog(1));
    assert!(ts.state().log.details.compare_override.is_none());
    assert!(ts.state().log.details.pending_select_path.is_none());
}

#[test]
fn conflict_resolver_scroll_follows_selected_block_and_handles_rebase_delete_special_and_staleness()
{
    use super::screen_text;
    use jbgit_core::{
        ConflictDocument, ConflictParseOptions, ConflictSideInfo, ConflictSidePresence, GitOp, Oid,
        SpecialConflictInfo, SpecialConflictKind, StageStatusSnapshot,
    };

    let mut ts = TestSession::new(super::test_state(".".into()));

    // 1. 120+ line file with 3 conflict blocks: pressing n/p keeps active block's first row visible.
    ts.dispatch(Action::OpenConflictResolver("src/big.rs".into()));
    let mut raw = String::new();
    for i in 1..=5 {
        raw.push_str(&format!("top {i}\n"));
    }
    raw.push_str("<<<<<<< HEAD\nb0-ours\n=======\nb0-theirs\n>>>>>>> feat\n");
    for i in 1..=55 {
        raw.push_str(&format!("mid1 {i}\n"));
    }
    raw.push_str("<<<<<<< HEAD\nb1-ours\n=======\nb1-theirs\n>>>>>>> feat\n");
    for i in 1..=55 {
        raw.push_str(&format!("mid2 {i}\n"));
    }
    raw.push_str("<<<<<<< HEAD\nb2-ours\n=======\nb2-theirs\n>>>>>>> feat\n");

    let doc = ConflictDocument::parse("src/big.rs", &raw, None, None);
    let b0_row = doc.block_first_row(0).unwrap().0;
    let b1_row = doc.block_first_row(1).unwrap().0;
    let b2_row = doc.block_first_row(2).unwrap().0;
    assert!(b2_row > 100);
    ts.deliver_engine_event(EngineEvent::ConflictDocumentLoaded { doc, epoch: 1 });
    let _ = ts.render(120, 24);
    let vh = ts
        .state()
        .modal_stack
        .conflict_merge()
        .unwrap()
        .scroll
        .viewport_height()
        .expect("viewport height bound");

    // Press `n` twice to jump from block 0 -> block 1 -> block 2.
    ts.send_key(KeyCode::Char('n'), KeyModifiers::NONE);
    let off1 = ts
        .state()
        .modal_stack
        .conflict_merge()
        .unwrap()
        .scroll
        .offset();
    assert!(
        b1_row >= off1 && b1_row < off1 + vh,
        "block 1 row {b1_row} must be inside visible window [{off1}, {})",
        off1 + vh
    );
    ts.send_key(KeyCode::Char('n'), KeyModifiers::NONE);
    let off2 = ts
        .state()
        .modal_stack
        .conflict_merge()
        .unwrap()
        .scroll
        .offset();
    assert!(
        b2_row >= off2 && b2_row < off2 + vh,
        "block 2 row {b2_row} must be inside visible window [{off2}, {})",
        off2 + vh
    );
    // Press `p` twice to jump back to block 1 -> block 0.
    ts.send_key(KeyCode::Char('p'), KeyModifiers::NONE);
    let off1b = ts
        .state()
        .modal_stack
        .conflict_merge()
        .unwrap()
        .scroll
        .offset();
    assert!(b1_row >= off1b && b1_row < off1b + vh);
    ts.send_key(KeyCode::Char('p'), KeyModifiers::NONE);
    let off0 = ts
        .state()
        .modal_stack
        .conflict_merge()
        .unwrap()
        .scroll
        .offset();
    assert!(b0_row >= off0 && b0_row < off0 + vh);

    // 2. Background StageStatusLoaded without `src/big.rs` in conflicted marks modal stale + warns.
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot::default()),
        epoch: 1,
    });
    assert!(
        ts.state()
            .modal_stack
            .conflict_merge()
            .unwrap()
            .externally_resolved
    );
    assert!(
        ts.state()
            .status_notice
            .as_deref()
            .is_some_and(|n| n.contains("externally")),
        "{:?}",
        ts.state().status_notice
    );
    let stale_txt = screen_text(&ts.render(120, 24));
    assert!(stale_txt.contains("resolved externally"), "{stale_txt}");
    ts.dispatch(Action::PopModal);

    // 3. Rebase reversed conflict shows `Yours (replayed: ...)` and `Theirs (onto: ...)`.
    ts.dispatch(Action::OpenConflictResolver("src/rb.rs".into()));
    let rb_doc = ConflictDocument::parse_with_options(
        "src/rb.rs",
        "<<<<<<< HEAD\nonto\n=======\nreplayed\n>>>>>>> feat\n",
        None,
        None,
        ConflictParseOptions {
            is_reversed: true,
            side_presence: ConflictSidePresence::BothPresent,
            default_ours_label: Some("feat"),
            default_theirs_label: Some("main"),
        },
    );
    ts.deliver_engine_event(EngineEvent::ConflictDocumentLoaded {
        doc: rb_doc,
        epoch: 2,
    });
    let rb_txt = screen_text(&ts.render(140, 30));
    assert!(rb_txt.contains("Yours (replayed: feat)"), "{rb_txt}");
    assert!(rb_txt.contains("Theirs (onto: main)"), "{rb_txt}");
    ts.dispatch(Action::PopModal);

    // 4. Delete/Modify conflict offers Keep/Delete buttons and emits SaveConflictResolution { delete: true }.
    ts.dispatch(Action::OpenConflictResolver("gone.txt".into()));
    let dm_doc = ConflictDocument::parse_with_options(
        "gone.txt",
        "local\n",
        Some("local\n"),
        None,
        ConflictParseOptions {
            is_reversed: false,
            side_presence: ConflictSidePresence::DeletedByTheirs,
            ..Default::default()
        },
    );
    ts.deliver_engine_event(EngineEvent::ConflictDocumentLoaded {
        doc: dm_doc,
        epoch: 3,
    });
    let dm_txt = screen_text(&ts.render(140, 30));
    assert!(dm_txt.contains("Keep Yours"), "{dm_txt}");
    assert!(dm_txt.contains("Delete File"), "{dm_txt}");
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Char('t'), KeyModifiers::NONE);
    let dm_del_txt = screen_text(&ts.render(140, 30));
    assert!(dm_del_txt.contains("Delete & Stage"), "{dm_del_txt}");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let reqs = ts.take_requests();
    assert!(reqs.iter().any(|(r, _)| matches!(
        r,
        TaskRequest::SaveConflictResolution {
            path,
            stage: true,
            delete: true,
            ..
        } if path == "gone.txt"
    )));

    // 5. SpecialConflictLoaded (Binary) closes text modal and opens dedicated ChoiceDialog.
    ts.dispatch(Action::OpenConflictResolver("assets/logo.png".into()));
    ts.deliver_engine_event(EngineEvent::SpecialConflictLoaded {
        info: SpecialConflictInfo {
            path: "assets/logo.png".into(),
            kind: SpecialConflictKind::Binary,
            is_reversed: false,
            ours: Some(ConflictSideInfo {
                oid: Oid::from_bytes([0x11; 20]),
                size: Some(2048),
                mode: 0o100644,
            }),
            theirs: Some(ConflictSideInfo {
                oid: Oid::from_bytes([0x22; 20]),
                size: Some(4096),
                mode: 0o100644,
            }),
            ours_label: "HEAD".into(),
            theirs_label: "feat".into(),
        },
        epoch: 4,
    });
    assert!(ts.state().modal_stack.conflict_merge().is_none());
    let bin_txt = screen_text(&ts.render(140, 30));
    assert!(bin_txt.contains("Binary Conflict"), "{bin_txt}");
    assert!(bin_txt.contains("1111111"), "{bin_txt}");
    assert!(bin_txt.contains("2.0 KiB"), "{bin_txt}");
    assert!(bin_txt.contains("2222222"), "{bin_txt}");
    assert!(bin_txt.contains("4.0 KiB"), "{bin_txt}");
    assert!(bin_txt.contains("Accept Yours"), "{bin_txt}");
    assert!(bin_txt.contains("Accept Theirs"), "{bin_txt}");
    assert!(bin_txt.contains("Open External Mergetool"), "{bin_txt}");
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let bin_reqs = ts.take_requests();
    assert!(bin_reqs.iter().any(|(r, _)| matches!(
        r,
        TaskRequest::RunGitOp {
            op: GitOp::AcceptSide { paths, ours: true }
        } if paths == &vec!["assets/logo.png".to_string()]
    )));
}

#[test]
fn conflict_queue_three_way_auto_merge_inline_edit_auto_advance_and_continue_prompt() {
    use super::screen_text;
    use jbgit_core::{
        ConflictChoice, ConflictDocument, ConflictParseOptions, FileStatusKind, GitOp,
        GitOpOutcome, OngoingKind, OngoingStep, RepoSnapshot, RepositoryState, StageEntry,
        StageStatusSnapshot,
    };

    let mut ts = TestSession::new(super::test_state(".".into()));
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(RepoSnapshot {
            repo_name: "demo".into(),
            head_branch: Some("main".into()),
            state: RepositoryState::Merge,
            ..Default::default()
        }),
        epoch: 1,
    });
    let mut stage = StageStatusSnapshot {
        conflicted: vec![
            StageEntry {
                path: "src/a.rs".into(),
                old_path: None,
                kind: FileStatusKind::Conflicted,
            },
            StageEntry {
                path: "src/b.rs".into(),
                old_path: None,
                kind: FileStatusKind::Conflicted,
            },
        ],
        ..Default::default()
    };
    stage
        .conflict_labels
        .insert("src/a.rs".into(), "Both Modified".into());
    stage
        .conflict_labels
        .insert("src/b.rs".into(), "Deleted by Them".into());
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(stage),
        epoch: 1,
    });

    // 1. Trigger Resolve Conflicts via `C` with 2 conflicted files -> opens ConflictQueue.
    ts.send_key(KeyCode::Char('C'), KeyModifiers::SHIFT);
    assert!(ts.state().modal_stack.conflict_queue().is_some());
    let q_txt = screen_text(&ts.render(140, 30));
    assert!(q_txt.contains("src/a.rs"), "{q_txt}");
    assert!(q_txt.contains("src/b.rs"), "{q_txt}");
    assert!(q_txt.contains("Yours (main)"), "{q_txt}");
    assert!(q_txt.contains("Unresolved"), "{q_txt}");

    // 2. Press Enter on src/a.rs -> opens 3-pane merger; deliver 3-way document.
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let reqs = ts.take_requests();
    assert!(reqs.iter().any(|(r, _)| matches!(
        r,
        TaskRequest::LoadConflictDocument { path } if path == "src/a.rs"
    )));
    let doc_a = ConflictDocument::from_three_way(
        "src/a.rs",
        "",
        Some("top\nmid\nbase_line\nsep\nend\n"),
        Some("top_left\nmid\nours_line\nsep\nend\n"),
        Some("top\nmid\ntheirs_line\nsep\nend_right\n"),
        ConflictParseOptions::default(),
    );
    assert_eq!(doc_a.non_conflicting_unresolved_count(), 2);
    ts.deliver_engine_event(EngineEvent::ConflictDocumentLoaded {
        doc: doc_a,
        epoch: 1,
    });
    let m_txt = screen_text(&ts.render(140, 32));
    assert!(m_txt.contains("Apply Auto (2)"), "{m_txt}");

    // 3. Press `a` (Apply Non-Conflicting) -> resolves LeftOnly & RightOnly, focuses block 1.
    ts.send_key(KeyCode::Char('a'), KeyModifiers::NONE);
    {
        let cm = ts.state().modal_stack.conflict_merge().unwrap();
        assert_eq!(cm.doc.as_ref().unwrap().unresolved_count(), 1);
        assert_eq!(cm.selected_block, 1);
    }

    // 4. Press `b` -> expands Base (:1) ancestor panel showing `base_line`.
    ts.send_key(KeyCode::Char('b'), KeyModifiers::NONE);
    let base_txt = screen_text(&ts.render(140, 32));
    assert!(base_txt.contains("Base Ancestor (:1)"), "{base_txt}");
    assert!(base_txt.contains("base_line"), "{base_txt}");

    // 5. Press `e` -> inline multi-line Result editor, type `_custom`, press Ctrl+S to apply.
    ts.send_key(KeyCode::Char('e'), KeyModifiers::NONE);
    assert!(
        ts.state()
            .modal_stack
            .conflict_merge()
            .unwrap()
            .inline_editor
            .is_some()
    );
    let ed_txt = screen_text(&ts.render(140, 32));
    assert!(ed_txt.contains("Editing Result"), "{ed_txt}");
    for ch in "_custom".chars() {
        ts.send_key(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    ts.send_key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    {
        let cm = ts.state().modal_stack.conflict_merge().unwrap();
        assert!(cm.inline_editor.is_none());
        assert_eq!(
            cm.doc.as_ref().unwrap().block(1).unwrap().choice,
            ConflictChoice::Custom(vec!["ours_line_custom".into()])
        );
    }

    // 6. Test single-block reset (`u`) and Neither (`d`), then restore Custom via `y`.
    ts.send_key(KeyCode::Char('p'), KeyModifiers::NONE);
    assert_eq!(
        ts.state()
            .modal_stack
            .conflict_merge()
            .unwrap()
            .selected_block,
        1
    );
    ts.send_key(KeyCode::Char('u'), KeyModifiers::NONE);
    assert_eq!(
        ts.state()
            .modal_stack
            .conflict_merge()
            .unwrap()
            .doc
            .as_ref()
            .unwrap()
            .block(1)
            .unwrap()
            .choice,
        ConflictChoice::Unresolved
    );
    ts.send_key(KeyCode::Char('d'), KeyModifiers::NONE);
    assert_eq!(
        ts.state()
            .modal_stack
            .conflict_merge()
            .unwrap()
            .doc
            .as_ref()
            .unwrap()
            .block(1)
            .unwrap()
            .choice,
        ConflictChoice::Neither
    );

    // 7. Save & Stage src/a.rs -> auto-advances straight to src/b.rs in queue!
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let reqs_a = ts.take_requests();
    assert!(reqs_a.iter().any(|(r, _)| matches!(
        r,
        TaskRequest::SaveConflictResolution {
            path,
            content,
            stage: true,
            delete: false
        } if path == "src/a.rs" && content == b"top_left\nmid\nsep\nend_right\n"
    )));
    assert!(reqs_a.iter().any(|(r, _)| matches!(
        r,
        TaskRequest::LoadConflictDocument { path } if path == "src/b.rs"
    )));
    assert_eq!(
        ts.state().modal_stack.conflict_merge().unwrap().path,
        "src/b.rs"
    );

    // 8. Resolve src/b.rs -> all queue entries resolved -> pops "All Conflicts Resolved" dialog!
    let doc_b = ConflictDocument::parse(
        "src/b.rs",
        "<<<<<<< HEAD\nb_ours\n=======\nb_theirs\n>>>>>>> feat\n",
        None,
        None,
    );
    ts.deliver_engine_event(EngineEvent::ConflictDocumentLoaded {
        doc: doc_b,
        epoch: 2,
    });
    ts.send_key(KeyCode::Char('y'), KeyModifiers::NONE);
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);

    let done_txt = screen_text(&ts.render(140, 32));
    assert!(done_txt.contains("All Conflicts Resolved"), "{done_txt}");
    assert!(done_txt.contains("Continue Merge"), "{done_txt}");

    // 9. Stay in queue (`Esc`) and test Revert Resolved (`r`) -> emits GitOp::UnresolveConflict!
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Char('r'), KeyModifiers::NONE);
    let rev_reqs = ts.take_requests();
    assert!(rev_reqs.iter().any(|(r, _)| matches!(
        r,
        TaskRequest::RunGitOp {
            op: GitOp::UnresolveConflict { paths }
        } if paths == &vec!["src/b.rs".to_string()]
    )));

    // 10. Simulate UnresolveConflict finishing, then batch Accept Yours (`y`) -> re-triggers Continue prompt -> Enter runs Ongoing::Continue!
    ts.deliver_engine_event(EngineEvent::GitOpFinished(GitOpOutcome::ok(
        GitOp::UnresolveConflict {
            paths: vec!["src/b.rs".into()],
        },
    )));
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Char('y'), KeyModifiers::NONE);
    let accept_reqs = ts.take_requests();
    assert!(accept_reqs.iter().any(|(r, _)| matches!(
        r,
        TaskRequest::RunGitOp {
            op: GitOp::AcceptSide { paths, ours: true }
        } if paths == &vec!["src/b.rs".to_string()]
    )));
    ts.deliver_engine_event(EngineEvent::GitOpFinished(GitOpOutcome::ok(
        GitOp::AcceptSide {
            paths: vec!["src/b.rs".into()],
            ours: true,
        },
    )));
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let cont_reqs = ts.take_requests();
    assert!(cont_reqs.iter().any(|(r, _)| matches!(
        r,
        TaskRequest::RunGitOp {
            op: GitOp::Ongoing {
                kind: OngoingKind::Merge,
                step: OngoingStep::Continue
            }
        }
    )));
    assert!(ts.state().modal_stack.conflict_queue().is_none());
}

#[test]
fn commit_polish_template_merge_msg_reformat_author_identity_allow_empty_and_undo_guard() {
    let mut snap = super::snapshot();
    snap.user_name = None;
    snap.user_email = None;
    let mut ts = TestSession::with_snapshot(snap);
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot::default()),
        epoch: 1,
    });
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));

    // 1. commit.template loads into empty editor; MERGE_MSG supersedes template.
    ts.deliver_engine_event(EngineEvent::CommitPrecheckLoaded {
        info: jbgit_engine::CommitPrecheckInfo {
            comment_char: '#',
            commit_template: Some("# Template hint".into()),
            ..Default::default()
        },
        epoch: ts
            .state()
            .request_slots
            .latest(jbgit_core::RequestSlotId::CommitPrecheck)
            .max(1),
    });
    assert_eq!(
        ts.state().stage_workbench.editor().text(),
        "# Template hint"
    );

    // Submitting comment-only template must be rejected as empty commit message!
    ts.dispatch(Action::SubmitCommit { and_push: false });
    assert!(ts.state().stage_workbench.empty_message_error());

    ts.deliver_engine_event(EngineEvent::CommitPrecheckLoaded {
        info: jbgit_engine::CommitPrecheckInfo {
            comment_char: '#',
            commit_template: Some("# Template hint\n".into()),
            prepared_message: Some("Merge branch 'feat' into main\n# Conflicts:\n#\ta.txt".into()),
            ..Default::default()
        },
        epoch: ts
            .state()
            .request_slots
            .latest(jbgit_core::RequestSlotId::CommitPrecheck)
            .max(2),
    });
    assert!(
        ts.state()
            .stage_workbench
            .editor()
            .text()
            .starts_with("Merge branch 'feat' into main")
    );

    // 2. Body > 72 col highlight + Reformat (`Alt+Q`) + undo.
    let long_msg = "feat: subject line\n\nThis is a very long body paragraph that definitely exceeds seventy two columns and should wrap nicely when reformatted.";
    ts.state_mut()
        .stage_workbench
        .apply_external_message(long_msg, std::time::Instant::now());
    ts.dispatch(Action::CommitEditorReformat);
    let formatted = ts.state().stage_workbench.editor().text();
    let lines: Vec<&str> = formatted.lines().collect();
    assert_eq!(lines[0], "feat: subject line");
    assert!(lines.len() >= 4, "expected wrapped lines: {formatted}");
    assert!(lines[2].len() <= 72 && lines[3].len() <= 72, "{formatted}");
    ts.dispatch(Action::CommitEditorUndo);
    assert_eq!(ts.state().stage_workbench.editor().text(), long_msg);

    // 3. Author autocomplete from recent repo commits via Tab.
    ts.dispatch(Action::CommitFocusAuthorInput);
    ts.type_str("ali");
    ts.send_key(KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(
        ts.state().stage_workbench.author_input(),
        "Alice <alice@x.io>"
    );
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(!ts.state().stage_workbench.editing_author());

    // 4a. Missing identity with empty staging & no tracked unstaged rejects cleanly
    //     with `toast.no_staged_to_commit` instead of opening a doomed IdentityDialog.
    ts.dispatch(Action::SubmitCommit { and_push: false });
    assert!(
        ts.state().modal_stack.last().is_none(),
        "must not open IdentityDialog when nothing can be committed"
    );
    assert_eq!(
        ts.state().status_notice.as_deref(),
        Some(ts.state().i18n.t("toast.no_staged_to_commit"))
    );

    // 4b. Missing identity with tracked unstaged changes asks `nothing_staged` confirmation
    //     FIRST, then confirming opens IdentityDialog with `stage_all_tracked: true`.
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot {
            unstaged: vec![jbgit_core::StageEntry {
                path: "tracked.rs".into(),
                old_path: None,
                kind: jbgit_core::FileStatusKind::Modified,
            }],
            ..Default::default()
        }),
        epoch: 2,
    });
    ts.dispatch(Action::SubmitCommit { and_push: false });
    assert!(
        matches!(
            ts.state().modal_stack.last(),
            Some(ModalLayer::Dialog(d))
                if matches!(d.as_ref(), crate::dialogs::Dialog::Choice(c)
                    if c.title == ts.state().i18n.t("dialog.nothing_staged.title"))
        ),
        "must confirm staging all tracked files before asking for identity"
    );
    ts.dispatch(Action::DialogConfirm);
    match ts.state().modal_stack.last() {
        Some(ModalLayer::Dialog(d)) => match d.as_ref() {
            crate::dialogs::Dialog::Identity(id) => {
                assert!(
                    id.pending_commit
                        .as_ref()
                        .is_some_and(|r| r.stage_all_tracked)
                );
            }
            other => panic!("expected IdentityDialog after confirming stage-all, got {other:?}"),
        },
        other => panic!("expected Dialog, got {other:?}"),
    }
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    // 4c. Failed `SetIdentity` clears `pending_commit_after_identity` so a stale commit
    //     cannot fire on a later unrelated SetIdentity.
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot::default()),
        epoch: 3,
    });
    ts.dispatch(Action::CommitToggleAllowEmpty);
    assert!(ts.state().stage_workbench.allow_empty());
    let _ = ts.take_requests();
    ts.dispatch(Action::SubmitCommit { and_push: false });
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::Dialog(d)) if matches!(d.as_ref(), crate::dialogs::Dialog::Identity(_))
    ));
    let id_screen = super::screen_text(&ts.render(100, 28));
    assert!(id_screen.contains("Configure Git Identity"), "{id_screen}");
    ts.type_str("Dev User");
    ts.send_key(KeyCode::Tab, KeyModifiers::NONE);
    ts.type_str("dev@example.com");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let set_id_op = jbgit_core::GitOp::SetIdentity {
        name: "Dev User".into(),
        email: "dev@example.com".into(),
        global: false,
    };
    assert_eq!(ts.take_git_ops(), vec![set_id_op.clone()]);
    ts.deliver_engine_event(EngineEvent::GitOpFinished(
        jbgit_core::GitOpOutcome::failed(
            set_id_op.clone(),
            jbgit_core::GitFailure::Other("permission denied".into()),
        ),
    ));
    assert!(
        ts.state().pending_commit_after_identity.is_none(),
        "failed SetIdentity must clear pending_commit_after_identity"
    );

    // 4d. Successful `SetIdentity` after resubmitting resumes `ExecuteCommit` with allow_empty: true!
    ts.dispatch(Action::SubmitCommit { and_push: false });
    ts.type_str("Dev User");
    ts.send_key(KeyCode::Tab, KeyModifiers::NONE);
    ts.type_str("dev@example.com");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(ts.take_git_ops(), vec![set_id_op.clone()]);
    let _ = ts.take_requests();
    ts.deliver_engine_event(EngineEvent::GitOpFinished(jbgit_core::GitOpOutcome::ok(
        set_id_op,
    )));
    let reqs = ts.take_requests();
    assert!(
        reqs.iter().any(|(r, _)| matches!(
            r,
            TaskRequest::ExecuteCommit { request, .. } if request.allow_empty
        )),
        "expected resumed ExecuteCommit with allow_empty=true, got {reqs:?}"
    );

    // 5. UndoLastCommit on a merge HEAD or already-pushed HEAD triggers danger confirmation.
    let mut pushed_merge_snap = super::snapshot();
    let head_oid = pushed_merge_snap.head_oid.unwrap();
    // Make HEAD a merge commit AND make origin/main point to HEAD (already pushed).
    if let Some(c) = std::sync::Arc::make_mut(&mut pushed_merge_snap.commits)
        .iter_mut()
        .find(|c| c.oid == head_oid)
    {
        c.parents = vec![Oid::from_bytes([11u8; 20]), Oid::from_bytes([10u8; 20])];
    }
    if let Some(r) = pushed_merge_snap
        .refs
        .iter_mut()
        .find(|r| r.kind == jbgit_core::RefKind::RemoteBranch && r.name == "origin/main")
    {
        r.target_oid = head_oid;
    }
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(pushed_merge_snap),
        epoch: 20,
    });
    let _ = ts.take_requests();
    ts.dispatch(Action::UndoLastCommit);
    assert!(
        ts.take_requests()
            .iter()
            .all(|(r, _)| !matches!(r, TaskRequest::UndoLastCommit)),
        "must not immediately undo pushed merge commit without confirmation"
    );
    match ts.state().modal_stack.last() {
        Some(ModalLayer::Dialog(d)) => match d.as_ref() {
            crate::dialogs::Dialog::Choice(c) => {
                assert_eq!(c.title, "Undo Last Commit?");
                assert!(c.danger);
                assert!(
                    c.body
                        .iter()
                        .any(|l| l.contains("merge commit") && l.contains("origin/main"))
                );
            }
            other => panic!("expected ChoiceDialog, got {other:?}"),
        },
        other => panic!("expected Dialog, got {other:?}"),
    }
    // Confirming the dialog executes UndoLastCommit.
    ts.dispatch(Action::DialogSelectOption {
        idx: 0,
        confirm: true,
    });
    assert!(
        ts.take_requests()
            .iter()
            .any(|(r, _)| matches!(r, TaskRequest::UndoLastCommit))
    );
}

#[test]
fn published_commit_with_index_warning_shows_recovery_without_retry_or_push() {
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    ts.dispatch(Action::CommitEditorPaste("completed".into()));
    ts.deliver_engine_event(EngineEvent::CommitCompleted(CommitOutcome {
        success: true,
        commit_oid: Some(Oid::from_bytes([12; 20])),
        short_sha: Some("abcdef0".into()),
        summary: "Committed abcdef0".into(),
        error_output: Some("Recovery index: /safe/index".into()),
        and_push: false,
        preserved_message: None,
    }));
    assert!(ts.state().stage_workbench.editor().is_empty());
    assert!(
        !ts.state()
            .stage_workbench
            .last_commit_banner()
            .unwrap()
            .can_undo
    );
    assert!(
        matches!(ts.state().modal_stack.last(), Some(ModalLayer::Dialog(d))
        if matches!(d.as_ref(), crate::dialogs::Dialog::Choice(c)
            if c.body.iter().any(|s| s.contains("/safe/index"))))
    );
}

#[test]
fn rollback_undo_rejects_external_edits_and_clears_on_commit_and_git_op() {
    use jbgit_core::{
        DiffContext, FileStatusKind, StageEntry, StageStatusSnapshot, WhitespaceMode,
    };

    let tmp = tempfile::TempDir::new().unwrap();
    let file_path = tmp.path().join("foo.rs");
    let base = b"line1\noriginal\n".to_vec();
    let before = b"line1\nmodified\n".to_vec();
    std::fs::write(&file_path, &before).unwrap();

    let mut snap = super::snapshot();
    snap.workdir = tmp.path().to_path_buf();
    let mut ts = TestSession::with_snapshot(snap);
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot {
            unstaged: vec![StageEntry {
                path: "foo.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
            }],
            ..Default::default()
        }),
        epoch: 1,
    });
    ts.advance_by(Duration::from_millis(60));
    let _ = ts.take_requests();

    let diff_key = StageDiffKey {
        path: "foo.rs".into(),
        old_path: None,
        side: StageDiffSide::Unstaged,
        context: DiffContext::Three,
        whitespace: WhitespaceMode::Default,
    };
    let make_diff = |local: &[u8]| {
        let tracker = jbgit_core::StageLineTracker::new(&base, &base, local);
        let (hunks, is_truncated) =
            tracker.build_interactive_hunks(false, DiffContext::Three, 20_000);
        Arc::new(ThreeDocStageDiff {
            key: diff_key.clone(),
            vcs_exists: true,
            staged_exists: true,
            local_exists: true,
            vcs_bytes: base.clone(),
            staged_bytes: base.clone(),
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

    // 1. Roll back line in foo.rs, write rolled-back content to disk, then edit externally.
    let ep1 = ts
        .state()
        .request_slots
        .latest(jbgit_core::RequestSlotId::StageFileDiff);
    ts.deliver_engine_event(EngineEvent::StageFileDiffLoaded {
        diff: make_diff(&before),
        epoch: ep1,
    });
    let _ = ts.take_requests();
    ts.dispatch(Action::FocusPane(PaneId::CommitDiffPreview));
    let rows = ts.state().stage_workbench.diff_rows().to_vec();
    let mod_row = rows
        .iter()
        .position(|r| matches!(r, crate::diff_session::DiffRow::Unified(_, _)))
        .unwrap();
    ts.dispatch(Action::StageDiffSelectLine {
        row_idx: mod_row + 1,
        extend: false,
    });
    ts.dispatch(Action::StageDiffRollbackSelection);
    let reqs = ts.take_requests();
    assert!(
        reqs.iter().any(
            |(r, _)| matches!(r, TaskRequest::WriteWorktreeBuffer { path, .. } if path == "foo.rs")
        ),
        "expected rollback WriteWorktreeBuffer, got {reqs:?}"
    );

    assert!(reqs.iter().any(|(req, _)| matches!(req,
        TaskRequest::WriteWorktreeBuffer { expected: Some(bytes), .. } if bytes == &before
    )));
    // A second keypress must not stage bytes from the pending rollback's old diff.
    ts.dispatch(Action::StageDiffStageSelection);
    assert!(
        !ts.take_requests()
            .iter()
            .any(|(r, _)| matches!(r, TaskRequest::ApplyStageBuffer { .. }))
    );
    // A rejected write must not leave an undo entry.
    ts.deliver_engine_event(EngineEvent::WorktreeWriteCompleted {
        request_id: 1,
        result: Err("external edit".into()),
    });
    std::fs::write(&file_path, b"line1\nbrand_new_external_edit\n").unwrap();
    ts.dispatch(Action::StageDiffUndoRollback);
    let undo_reqs = ts.take_requests();
    assert!(
        undo_reqs
            .iter()
            .all(|(r, _)| !matches!(r, TaskRequest::WriteWorktreeBuffer { .. })),
        "stale undo must NOT overwrite externally edited disk file: {undo_reqs:?}"
    );

    // 2. Roll back again, then commit succeeds -> undo stack must be cleared.
    std::fs::write(&file_path, &before).unwrap();
    let ep2 = ts
        .state()
        .request_slots
        .latest(jbgit_core::RequestSlotId::StageFileDiff);
    ts.deliver_engine_event(EngineEvent::StageFileDiffLoaded {
        diff: make_diff(&before),
        epoch: ep2,
    });
    let _ = ts.take_requests();
    ts.dispatch(Action::StageDiffSelectLine {
        row_idx: mod_row + 1,
        extend: false,
    });
    ts.dispatch(Action::StageDiffRollbackSelection);
    let rolled = ts
        .take_requests()
        .into_iter()
        .find_map(|(r, _)| match r {
            TaskRequest::WriteWorktreeBuffer {
                new_local_bytes, ..
            } => new_local_bytes,
            _ => None,
        })
        .expect("expected rollback buffer");
    std::fs::write(&file_path, &rolled).unwrap();
    ts.deliver_engine_event(EngineEvent::WorktreeWriteCompleted {
        request_id: 2,
        result: Ok(()),
    });
    ts.dispatch(Action::StageDiffUndoRollback);
    assert!(ts.take_requests().iter().any(|(req, _)| matches!(req,
        TaskRequest::WriteWorktreeBuffer { expected: Some(old), new_local_bytes: Some(new), .. }
            if old == &rolled && new == &before)));
    ts.deliver_engine_event(EngineEvent::WorktreeWriteCompleted {
        request_id: 3,
        result: Err("write failed".into()),
    });
    ts.dispatch(Action::StageDiffUndoRollback);
    assert!(
        ts.take_requests()
            .iter()
            .any(|(req, _)| matches!(req, TaskRequest::WriteWorktreeBuffer { .. }))
    );
    ts.deliver_engine_event(EngineEvent::WorktreeWriteCompleted {
        request_id: 4,
        result: Err("write failed".into()),
    });

    ts.deliver_engine_event(EngineEvent::CommitCompleted(CommitOutcome {
        success: true,
        commit_oid: Some(Oid::from_bytes([9u8; 20])),
        short_sha: Some("0909090".into()),
        summary: "Committed".into(),
        error_output: None,
        and_push: false,
        preserved_message: None,
    }));
    let _ = ts.take_requests();
    ts.dispatch(Action::StageDiffUndoRollback);
    let after_commit_reqs = ts.take_requests();
    assert!(
        after_commit_reqs
            .iter()
            .all(|(r, _)| !matches!(r, TaskRequest::WriteWorktreeBuffer { .. })),
        "undo stack must be cleared after CommitCompleted: {after_commit_reqs:?}"
    );
}

#[test]
fn submenu_hover_timer_never_truncates_dialog_pushed_above_context_menu() {
    use crate::app::{ContextMenuItem, MENU_HOVER_DELAY, MenuHover};

    let mut ts = TestSession::with_snapshot(super::snapshot());
    let items = vec![ContextMenuItem::submenu(
        "More",
        None,
        vec![ContextMenuItem::run(
            "Sub",
            None,
            None,
            vec![Action::RefreshAll],
        )],
    )];
    ts.dispatch(Action::OpenContextMenu {
        anchor: (5, 5),
        items,
        depth: 0,
    });
    // Arm submenu hover timer.
    let now = ts.now();
    ts.state_mut().menu_hover = Some(MenuHover {
        depth: 0,
        item_idx: 0,
        due: now + MENU_HOVER_DELAY,
    });

    // Async EngineEvent pushes an IndexLock dialog above the context menu.
    ts.deliver_engine_event(EngineEvent::IndexLockDetected {
        lock_path: ".git/index.lock".into(),
        message: "File exists".into(),
        retry_args: vec!["status".into()],
        retry_stdin: None,
        retry_env: Vec::new(),
        retry_is_read_only: true,
        retry_refresh_after: RefreshScope::None,
    });
    assert!(
        ts.state().menu_hover.is_none(),
        "push_modal must clear pending menu_hover"
    );
    assert_eq!(ts.state().modal_stack.len(), 2);

    // Even if a MenuHover were somehow still due, take_due_menu_hover_action must abort.
    ts.state_mut().menu_hover = Some(MenuHover {
        depth: 0,
        item_idx: 0,
        due: now + MENU_HOVER_DELAY,
    });
    ts.advance_by(MENU_HOVER_DELAY + Duration::from_millis(50));
    assert_eq!(
        ts.state().modal_stack.len(),
        2,
        "submenu hover timer must not truncate dialog above context menu"
    );
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::Dialog(_))
    ));
}

#[test]
fn engine_error_suppresses_infinite_retry_and_preserves_commit_in_progress() {
    use jbgit_core::{
        DetailsKey, DiffContext, FileDiffKey, FileStatusKind, StageEntry, StageStatusSnapshot,
        WhitespaceMode,
    };

    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot {
            unstaged: vec![StageEntry {
                path: "src/broken.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
            }],
            ..Default::default()
        }),
        epoch: 1,
    });
    ts.advance_by(Duration::from_millis(100));
    let _ = ts.take_requests();

    // Mark a commit in progress and a Log file diff in flight.
    ts.state_mut()
        .stage_workbench
        .begin_commit_confirmed("pending");
    let top_oid = ts.state().log_commit_at(0).unwrap().oid;
    let log_diff_key = FileDiffKey {
        details: DetailsKey::single(top_oid),
        path: "src/a.rs".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: WhitespaceMode::Default,
    };
    ts.state_mut().log.details.diff.requested = Some(log_diff_key);

    // Deliver unrelated EngineEvent::Error -> must NOT re-request StageFileDiff or unlock commit.
    ts.deliver_engine_event(EngineEvent::Error("unreadable blob".into()));
    let retry_reqs = ts.take_requests();
    assert!(
        retry_reqs.is_empty(),
        "EngineEvent::Error must not trigger hot retry loop: {retry_reqs:?}"
    );
    assert!(
        ts.state().stage_workbench.commit_in_progress(),
        "unrelated EngineEvent::Error must not clear commit_in_progress"
    );

    // Explicit RefreshAll clears in-flight markers so the user can retry.
    ts.dispatch(Action::RefreshAll);
    assert!(ts.state().log.details.diff.requested.is_none());
}

#[test]
fn update_project_stash_restores_on_clean_snapshot_and_skips_unrelated_stash() {
    use jbgit_core::{
        GitFailure, GitOp, GitOpOutcome, OngoingKind, OngoingStep, RepositoryState, StashEntry,
    };

    let mut merge_snap = super::snapshot();
    merge_snap.state = RepositoryState::Merge;
    merge_snap.stashes = vec![
        StashEntry {
            index: 0,
            oid: Oid::from_bytes([1u8; 20]),
            message: "WIP on main: unrelated user work".into(),
            timestamp: 100,
        },
        StashEntry {
            index: 1,
            oid: Oid::from_bytes([2u8; 20]),
            message: "On main: jbgit update project".into(),
            timestamp: 99,
        },
    ];
    let mut ts = TestSession::with_snapshot(merge_snap.clone());

    let mut failed = GitOpOutcome::failed(
        GitOp::UpdateProject {
            mode: None,
            save_changes: true,
            update_other_branches: false,
            update_submodules: false,
        },
        GitFailure::Conflicts,
    );
    failed.stash_kept = true;
    ts.deliver_engine_event(EngineEvent::GitOpFinished(failed));
    assert!(ts.state().pending_update_stash);

    // Continue succeeds BEFORE RepoSnapshotLoaded clears Merge state.
    ts.deliver_engine_event(EngineEvent::GitOpFinished(GitOpOutcome::ok(
        GitOp::Ongoing {
            kind: OngoingKind::Merge,
            step: OngoingStep::Continue,
        },
    )));
    assert!(ts.state().pending_update_stash);
    assert!(ts.take_git_ops().is_empty());

    // Now fresh Clean snapshot lands -> must pop matching stash index 1 (NOT 0!).
    let mut clean_snap = merge_snap.clone();
    clean_snap.state = RepositoryState::Clean;
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(clean_snap),
        epoch: 5,
    });
    assert!(!ts.state().pending_update_stash);
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::StashApply {
            index: 1,
            pop: true,
            reinstate_index: false,
        }]
    );

    // If update stash was already manually popped leaving only an unrelated stash@{0},
    // auto-restore must NOT pop unrelated stash@{0}.
    ts.state_mut().pending_update_stash = true;
    ts.state_mut().pending_update_stash_restore = true;
    let mut unrelated_only = merge_snap;
    unrelated_only.state = RepositoryState::Clean;
    unrelated_only.stashes.truncate(1);
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(unrelated_only),
        epoch: 6,
    });
    assert!(!ts.state().pending_update_stash);
    assert!(
        ts.take_git_ops().is_empty(),
        "must never pop unrelated stash@{{0}}"
    );
}

#[test]
fn noop_mouse_move_preserves_redraw_and_cross_tab_log_nav_updates_focus() {
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.state_mut().needs_redraw = true;
    ts.dispatch(Action::MouseMove { col: 0, row: 0 });
    assert!(
        ts.state().needs_redraw,
        "no-op MouseMove must not clobber needs_redraw=true"
    );

    ts.state_mut().needs_redraw = false;
    ts.dispatch(Action::MouseMove { col: 0, row: 0 });
    assert!(
        !ts.state().needs_redraw,
        "no-op MouseMove must keep needs_redraw=false"
    );

    // Cross-tab Log navigation from Commit tab must update focused_pane to LogCommitTable.
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    assert_eq!(ts.state().focused_pane, PaneId::CommitChangesTree);
    ts.dispatch(Action::FilterLogByPath("src/lib.rs".into()));
    assert_eq!(ts.state().active_tab, WorkspaceTab::Log);
    assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);

    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::ShowDirectoryHistory("src".into()));
    assert_eq!(ts.state().active_tab, WorkspaceTab::Log);
    assert_eq!(ts.state().focused_pane, PaneId::LogCommitTable);
}

#[test]
fn compare_with_local_cache_invalidated_and_p2_invariants_hold() {
    use jbgit_core::{
        CommitChangesBundle, DetailsKey, DetailsMode, DiffContext, FileChange, FileDiff,
        FileDiffKey, FileStatusKind, RefInfo, RefKind, StageStatusSnapshot, WhitespaceMode,
    };

    let mut snap = super::snapshot();
    // Add a remote whose name contains '/' to test split_tracking P2 fix.
    let head = snap.head_oid.unwrap();
    snap.remotes.push(jbgit_core::RemoteInfo {
        name: "team/upstream".into(),
        fetch_url: Some("https://example.com/team/repo.git".into()),
        push_url: None,
        push_refspecs: Vec::new(),
    });
    snap.refs.push(RefInfo {
        name: "team/upstream/feat".into(),
        full_name: "refs/remotes/team/upstream/feat".into(),
        kind: RefKind::RemoteBranch,
        target_oid: head,
        is_head: false,
        upstream: None,
        ahead_behind: None,
    });
    let mut ts = TestSession::with_snapshot(snap);

    // 1. CompareWithLocal entries evicted on StageStatusLoaded & RefreshAll, normal entries kept.
    let normal_det = DetailsKey::single(head);
    let local_det = DetailsKey {
        oids: vec![head],
        mode: DetailsMode::CompareWithLocal,
        parent_index: 0,
        path_prefix: None,
    };
    let normal_diff_key = FileDiffKey {
        details: normal_det.clone(),
        path: "a.rs".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: WhitespaceMode::Default,
    };
    let local_diff_key = FileDiffKey {
        details: local_det.clone(),
        path: "a.rs".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: WhitespaceMode::Default,
    };
    let make_bundle = |key: DetailsKey| {
        Arc::new(CommitChangesBundle {
            key,
            details: vec![],
            changes: vec![FileChange {
                path: "a.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
                additions: 1,
                deletions: 0,
                is_binary: false,
                exists_in_workdir: true,
                old_oid: None,
                new_oid: None,
            }],
        })
    };
    let make_diff = |key: FileDiffKey| {
        Arc::new(FileDiff {
            key,
            hunks: vec![],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        })
    };
    ts.state_mut()
        .diff_caches
        .insert_details(make_bundle(normal_det.clone()));
    ts.state_mut()
        .diff_caches
        .insert_details(make_bundle(local_det.clone()));
    ts.state_mut()
        .diff_caches
        .insert_diff(make_diff(normal_diff_key.clone()));
    ts.state_mut()
        .diff_caches
        .insert_diff(make_diff(local_diff_key.clone()));

    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot::default()),
        epoch: 1,
    });
    assert!(ts.state().diff_caches.peek_details(&normal_det).is_some());
    assert!(ts.state().diff_caches.peek_details(&local_det).is_none());
    assert!(ts.state().diff_caches.peek_diff(&normal_diff_key).is_some());
    assert!(ts.state().diff_caches.peek_diff(&local_diff_key).is_none());

    // 2. ScrollViewport::reset clears max_scroll while preserving viewport_h.
    let mut vp = crate::app::ScrollViewport::new();
    vp.bind_bound(20, 0);
    vp.reset();
    assert_eq!(vp.viewport_height(), Some(20));
    assert_eq!(vp.max_scroll(), None);
    vp.set_offset(50);
    assert_eq!(vp.offset(), 50);

    // 3. checkout_remote uses snap.split_tracking for remotes containing '/'.
    let _ = ts.take_git_ops();
    ts.dispatch(Action::CheckoutRemoteBranch {
        remote_ref: "team/upstream/feat".into(),
    });
    let ops = ts.take_git_ops();
    assert!(
        ops.iter().any(|op| matches!(
            op,
            jbgit_core::GitOp::CheckoutNewBranch { name, start, .. }
                if name == "feat" && start == "team/upstream/feat"
        )),
        "expected CheckoutNewBranch(name='feat') for remote with '/', got {ops:?}"
    );

    // 4. open_conflict_resolver brings buried conflict modal to top of stack.
    ts.state_mut()
        .modal_stack
        .open_conflict_resolver(crate::app::ConflictMergeState {
            path: "a.rs".into(),
            ..Default::default()
        });
    ts.dispatch(Action::OpenPopup {
        kind: crate::app::PopupKind::ShortcutsHelp,
        initial_query: String::new(),
    });
    assert!(!matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ConflictResolver(_))
    ));
    ts.state_mut()
        .modal_stack
        .open_conflict_resolver(crate::app::ConflictMergeState {
            path: "b.rs".into(),
            ..Default::default()
        });
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::ConflictResolver(cm)) if cm.path == "b.rs"
    ));

    // 5. ModalPaste types into FileHistory list search (`fh.search_editing`).
    ts.dispatch(Action::OpenFileHistory {
        path: "a.rs".into(),
        start_oid: None,
        follow_renames: true,
        line_range: None,
    });
    ts.dispatch(Action::FileHistorySearchOpen);
    ts.dispatch(Action::ModalPaste("needle\n".into()));
    let fh = ts.state().modal_stack.file_history().unwrap();
    assert_eq!(fh.search_query, "needle");
}

#[test]
fn rebase_todo_preview_loads_from_dialog_and_schedules_syntax_on_arrival_and_cache_hit() {
    use jbgit_core::{
        CommitChangesBundle, DiffContext, DiffHunk, DiffLine, DiffLineKind, FileChange, FileDiff,
        FileDiffKey, FileStatusKind, RebaseOptions, RequestSlotId, WhitespaceMode,
    };

    let snap = super::snapshot();
    let mut ts = TestSession::with_snapshot(snap);
    ts.host.defer_async_jobs = true;
    let _ = ts.take_requests();

    ts.dispatch(Action::OpenInteractiveRebaseFromDialog(RebaseOptions {
        onto: "origin/main".into(),
        interactive: true,
        ..Default::default()
    }));
    let reqs = ts.take_requests();
    let det_key = reqs
        .iter()
        .find_map(|(r, _)| match r {
            TaskRequest::LoadCommitDetails {
                slot: RequestSlotId::RebaseCommitDetails,
                key,
            } => Some(key.clone()),
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!(
                "OpenInteractiveRebaseFromDialog must immediately request details preview: {reqs:?}"
            )
        });
    let det_epoch = ts
        .state()
        .request_slots
        .latest(RequestSlotId::RebaseCommitDetails);
    ts.deliver_engine_event(EngineEvent::CommitDetailsLoaded {
        slot: RequestSlotId::RebaseCommitDetails,
        bundle: Arc::new(CommitChangesBundle {
            key: det_key.clone(),
            details: vec![],
            changes: vec![FileChange {
                path: "src/main.rs".into(),
                old_path: None,
                kind: FileStatusKind::Modified,
                additions: 1,
                deletions: 0,
                is_binary: false,
                exists_in_workdir: true,
                old_oid: None,
                new_oid: None,
            }],
        }),
        epoch: det_epoch,
    });

    // Enable show_diff on RebaseTodoDialog and trigger preview sync.
    if let Some(ModalLayer::Dialog(d)) = ts.state_mut().modal_stack.last_mut()
        && let crate::dialogs::Dialog::RebaseTodo(r) = d.as_mut()
    {
        r.show_diff = true;
    }
    let mut fx = Vec::new();
    ts.state_mut().sync_rebase_todo_preview(&mut fx);
    assert!(
        fx.iter().any(|e| matches!(
            e,
            crate::app::Effect::RequestFileDiff {
                slot: RequestSlotId::RebaseFileDiff,
                ..
            }
        )),
        "expected RebaseFileDiff request, got {fx:?}"
    );

    let diff_key = FileDiffKey {
        details: det_key,
        path: "src/main.rs".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: WhitespaceMode::Default,
    };
    ts.host.pending_syntax.clear();
    let diff_epoch = ts
        .state()
        .request_slots
        .latest(RequestSlotId::RebaseFileDiff);
    ts.deliver_engine_event(EngineEvent::FileDiffLoaded {
        slot: RequestSlotId::RebaseFileDiff,
        diff: Arc::new(FileDiff {
            key: diff_key,
            hunks: vec![DiffHunk {
                header: "@@ -1,1 +1,2 @@".into(),
                lines: vec![DiffLine {
                    kind: DiffLineKind::Added,
                    old_lineno: None,
                    new_lineno: Some(2),
                    text: "fn main() {}".into(),
                    word_ranges: Vec::new(),
                }],
            }],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        }),
        epoch: diff_epoch,
    });
    assert!(
        !ts.host.pending_syntax.is_empty(),
        "RebaseTodo FileDiffLoaded must schedule syntax highlight"
    );

    // Cache-hit path in sync_rebase_todo_preview also schedules syntax when syntax isn't cached yet.
    ts.state_mut().file_syntax.invalidate();
    let mut cache_fx = Vec::new();
    ts.state_mut().sync_rebase_todo_preview(&mut cache_fx);
    assert!(
        cache_fx
            .iter()
            .any(|e| matches!(e, crate::app::Effect::RequestSyntaxHighlight(_))),
        "RebaseTodo cache hit must schedule syntax highlight: {cache_fx:?}"
    );
}

#[test]
fn commit_completion_keeps_new_draft_but_records_the_submitted_message() {
    let (mut ts, dir, file) = draft_test_session("pending");
    ts.dispatch(Action::CommitToggleAllowEmpty);
    let is_button = |t: &crate::hit_test::HitTarget| {
        matches!(t, crate::hit_test::HitTarget::CommitButton { .. })
    };
    ts.render(140, 40);
    assert!(ts.hit_center_of(is_button).is_some());
    ts.type_str("already submitted");
    ts.dispatch(Action::SubmitCommit { and_push: false });
    assert!(ts.state().stage_workbench.commit_in_progress());

    ts.dispatch(Action::CommitEditorSelectAll);
    ts.render(140, 40);
    assert!(ts.hit_center_of(is_button).is_none());
    ts.dispatch(Action::CommitEditorPaste("next draft".into()));
    ts.dispatch(Action::SubmitCommit { and_push: true });
    let requests = ts.take_requests();
    assert_eq!(
        requests
            .iter()
            .filter(|(req, _)| matches!(req, TaskRequest::ExecuteCommit { .. }))
            .count(),
        1
    );
    ts.deliver_engine_event(EngineEvent::CommitCompleted(CommitOutcome {
        success: true,
        commit_oid: Some(Oid::from_bytes([12; 20])),
        short_sha: Some("abcdef0".into()),
        summary: "Committed abcdef0".into(),
        error_output: None,
        and_push: false,
        preserved_message: None,
    }));
    let wb = &ts.state().stage_workbench;
    assert!(!wb.commit_in_progress());
    assert_eq!(wb.editor().text(), "next draft");
    assert_eq!(
        wb.commit_history_candidates(None),
        ["next draft", "already submitted"]
    );
    ts.render(140, 40);
    assert!(ts.hit_center_of(is_button).is_some());
    let _ = ts.session.shutdown();
    assert_eq!(std::fs::read_to_string(file).unwrap(), "next draft");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn empty_commit_notice_clears_only_after_valid_edits() {
    let (mut ts, dir, _) = draft_test_session("empty-notice");
    ts.dispatch(Action::SubmitCommit { and_push: false });
    ts.dispatch(Action::CommitEditorPaste("  \n# note".into()));
    assert!(ts.state().stage_workbench.empty_message_error());
    assert_eq!(
        ts.state().status_notice.as_deref(),
        Some(ts.state().i18n.t("common.commit_msg_empty"))
    );
    ts.dispatch(Action::CommitEditorNewline);
    ts.type_str("valid");
    assert!(!ts.state().stage_workbench.empty_message_error());
    assert!(ts.state().status_notice.is_none());
    ts.dispatch(Action::CommitEditorSelectAll);
    ts.dispatch(Action::CommitEditorDelete);
    ts.dispatch(Action::SubmitCommit { and_push: false });
    ts.dispatch(Action::Notice("other feedback".into()));
    ts.dispatch(Action::CommitEditorUndo);
    assert_eq!(
        ts.state().stage_workbench.editor().text(),
        "  \n# note\nvalid"
    );
    assert!(!ts.state().stage_workbench.empty_message_error());
    assert_eq!(ts.state().status_notice.as_deref(), Some("other feedback"));
    let _ = ts.session.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn stage_group_headings_are_neutral_except_conflicts() {
    let entry = |path: &str, kind| StageEntry {
        path: path.into(),
        old_path: None,
        kind,
    };
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot {
            staged: vec![entry("a.rs", FileStatusKind::Added)],
            unstaged: vec![entry("b.rs", FileStatusKind::Modified)],
            untracked: vec![entry("c.txt", FileStatusKind::Untracked)],
            conflicted: vec![entry("d.rs", FileStatusKind::Conflicted)],
            ..Default::default()
        }),
        epoch: 1,
    });
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    let buf = ts.render(120, 40);
    let theme = ts.state().theme.clone();

    // Untracked files fold into the Unstaged group by default.
    let heading_cell = |label: &str, count: usize| {
        let needle = format!("{label} ({count})");
        (0..buf.area.height)
            .find_map(|y| {
                let text = super::row_text(&buf, y);
                let col = text.find(&needle)?;
                Some((text[..col].width() as u16, y))
            })
            .unwrap_or_else(|| {
                panic!(
                    "heading `{needle}` not rendered:\n{}",
                    super::screen_text(&buf)
                )
            })
    };
    for (label, count, title_fg) in [
        ("Staged", 1, theme.fg_bright),
        ("Unstaged", 2, theme.fg_bright),
        ("Merge Conflicts", 1, theme.status_conflicted),
    ] {
        let (x, y) = heading_cell(label, count);
        assert_eq!(buf[(x, y)].fg, title_fg, "{label} title");
        let count_x = x + label.width() as u16 + 1;
        assert_eq!(buf[(count_x, y)].fg, theme.fg_muted, "{label} count");
    }
}

#[test]
fn startup_config_problems_are_visible_in_header_and_console() {
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.state_mut().i18n = Arc::new(crate::i18n::I18n::load("en-US", None));
    ts.session.report_config_errors(vec![
        (
            PathBuf::from("profiles/user settings/jbgit.toml"),
            crate::config::ConfigProblem::Invalid("invalid key".into()),
        ),
        (
            PathBuf::from("themes/darcula.toml"),
            std::io::Error::other("access denied").into(),
        ),
    ]);
    let screen = super::screen_text(&ts.render(130, 30));
    assert!(
        screen.contains("Config errors (2), see Console"),
        "{screen}"
    );
    assert!(!ts.state().console.has_running());
    ts.state_mut().repo_error = Some("Repo unavailable".into());
    let header = super::row_text(&ts.render(130, 30), 0);
    assert!(
        header.contains("Config errors") && header.contains("Repo unavailable"),
        "{header}"
    );
    ts.state_mut().repo_error = None;
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Console));
    let console = super::screen_text(&ts.render(130, 30));
    for text in [
        "Startup configuration",
        "jbgit.toml",
        "invalid key",
        "darcula.toml",
        "access denied",
    ] {
        assert!(console.contains(text), "{console}");
    }
}
