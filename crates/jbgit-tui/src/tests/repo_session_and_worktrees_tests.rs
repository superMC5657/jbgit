//! Spec 12 #09 (repository session rebind + switcher) and #10 (worktrees).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossterm::event::{Event, KeyCode, KeyModifiers, MouseButton, MouseEventKind};
use jbgit_core::{
    GitFailure, GitOp, GitOpOutcome, GitVersion, PaneId, RepoSnapshot, WorkspaceTab,
    WorktreeBranch, WorktreeInfo,
};
use jbgit_engine::EngineEvent;
use tempfile::TempDir;

use crate::app::{Action, ModalLayer, UiAsyncEvent};
use crate::branches_popup::{PopupRow, build_popup_rows};
use crate::dialogs::Dialog;
use crate::repo_switcher::{RecentRepos, SwitcherSource};
use crate::session::SessionInput;

use super::{TestSession, find_item, item_run_actions, oid, screen_text, snapshot, test_state};

/// `main` checked out in `<root>/jbgit` (current), `feature/dag-layout` in a
/// locked linked worktree, a detached prunable one; real directories so
/// switching validates.
fn worktree_fixture() -> (TempDir, RepoSnapshot) {
    let root = TempDir::new().unwrap();
    let main = root.path().join("jbgit");
    let feature = root.path().join("jbgit-feature");
    std::fs::create_dir_all(main.join(".git")).unwrap();
    std::fs::create_dir_all(&feature).unwrap();
    let mut snap = snapshot();
    snap.workdir = main.clone();
    snap.git_dir = main.join(".git");
    snap.common_dir = main.join(".git");
    snap.worktrees = vec![
        WorktreeInfo {
            path: main,
            head: Some(oid(12)),
            branch: Some("main".into()),
            is_main: true,
            ..WorktreeInfo::default()
        },
        WorktreeInfo {
            path: feature,
            head: Some(oid(5)),
            branch: Some("feature/dag-layout".into()),
            locked: Some("usb".into()),
            ..WorktreeInfo::default()
        },
        WorktreeInfo {
            path: root.path().join("gone"),
            head: Some(oid(3)),
            detached: true,
            prunable: Some("gitdir file points to non-existent location".into()),
            ..WorktreeInfo::default()
        },
    ];
    (root, snap)
}

fn key(ts: &mut TestSession, c: char) {
    ts.send_key(KeyCode::Char(c), KeyModifiers::NONE);
}

fn top_dialog(ts: &TestSession) -> &Dialog {
    match ts.state().modal_stack.last() {
        Some(ModalLayer::Dialog(d)) => d.as_ref(),
        other => panic!("expected dialog, got {other:?}"),
    }
}

fn dialog_input_value(ts: &TestSession) -> String {
    match top_dialog(ts) {
        Dialog::Input(i) => i.value.clone(),
        other => panic!("expected input dialog, got {other:?}"),
    }
}

fn clear_input(ts: &mut TestSession) {
    ts.send_key(KeyCode::Char('u'), KeyModifiers::CONTROL);
}

fn worktrees_selected(ts: &TestSession) -> usize {
    ts.state()
        .modal_stack
        .iter()
        .find_map(|l| match l {
            ModalLayer::Worktrees(ws) => Some(ws.selected),
            _ => None,
        })
        .expect("Worktrees modal open")
}

fn loaded(snap: RepoSnapshot) -> EngineEvent {
    EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(snap),
        epoch: 1,
    }
}

fn repo_snapshot_at(dir: &Path, name: &str, branch: &str) -> RepoSnapshot {
    let mut snap = snapshot();
    snap.repo_name = name.into();
    snap.workdir = dir.to_path_buf();
    snap.git_dir = dir.join(".git");
    snap.common_dir = dir.join(".git");
    snap.head_branch = Some(branch.into());
    snap
}

#[test]
fn late_results_of_the_previous_repository_are_dropped_after_rebind() {
    let a = TempDir::new().unwrap();
    let b = TempDir::new().unwrap();
    let mut ts = TestSession::new(test_state(a.path().to_path_buf()));
    let gen_a = ts.session.generation();
    ts.step([SessionInput::EngineFrom(
        gen_a,
        loaded(repo_snapshot_at(a.path(), "repo-a", "main")),
    )]);
    assert_eq!(
        ts.state().repo_snapshot.as_ref().unwrap().repo_name,
        "repo-a"
    );

    // A slow diff / operation of A is in flight when the user switches.
    ts.state_mut().git_ops_running = 1;
    ts.session.prepare_unbind();
    ts.session.rebind(test_state(b.path().to_path_buf()), true);
    let gen_b = ts.session.generation();
    assert_ne!(gen_a, gen_b);
    assert!(ts.state().repo_snapshot.is_none());
    assert_eq!(ts.state().git_ops_running, 0);
    assert!(
        ts.state()
            .status_notice
            .as_deref()
            .is_some_and(|s| s.starts_with("Switched to ")),
        "switch is announced in header status_notice: {:?}",
        ts.state().status_notice
    );
    assert!(ts.state().notification.is_none());

    // A's late results arrive stamped with A's generation: all dropped.
    ts.step([
        SessionInput::EngineFrom(gen_a, loaded(repo_snapshot_at(a.path(), "repo-a", "main"))),
        SessionInput::EngineFrom(
            gen_a,
            EngineEvent::GitOpFinished(GitOpOutcome::ok(GitOp::Fetch)),
        ),
        SessionInput::UiAsyncFrom(
            gen_a,
            UiAsyncEvent::ContainingBranches {
                oid: oid(1),
                token: jbgit_core::RequestEpoch::new().issue(),
                names: vec!["leak".into()],
            },
        ),
    ]);
    assert!(ts.state().repo_snapshot.is_none(), "A must not pollute B");
    assert_eq!(ts.state().git_ops_running, 0);

    // B's own results are applied.
    ts.step([SessionInput::EngineFrom(
        gen_b,
        loaded(repo_snapshot_at(b.path(), "repo-b", "develop")),
    )]);
    let text = screen_text(&ts.render(120, 30));
    assert!(text.contains("repo-b"), "{text}");
    assert!(text.contains("develop"), "{text}");
    assert!(!text.contains("repo-a"), "{text}");
}

#[test]
fn snapshot_uses_background_commit_files_without_rereading_disk() {
    let tmp = TempDir::new().unwrap();
    let snap = repo_snapshot_at(tmp.path(), "repo", "main");
    std::fs::create_dir_all(&snap.git_dir).unwrap();
    std::fs::write(snap.git_dir.join("jbgit-commit-draft"), "late draft").unwrap();
    std::fs::write(snap.common_dir.join("jbgit-commit-history"), "late history").unwrap();
    let mut ts = TestSession::new(test_state(tmp.path().to_path_buf()));
    ts.deliver_engine_event(EngineEvent::CommitFilesLoaded {
        draft: None,
        history: Some("background history".into()),
    });
    ts.deliver_engine_event(loaded(snap));
    assert_eq!(ts.state().stage_workbench.editor().text(), "");
    assert_eq!(
        ts.state().stage_workbench.commit_history_candidates(None),
        vec!["background history"]
    );
}

#[test]
fn draft_edits_before_first_snapshot_survive_delayed_load_and_unbind() {
    for clear in [false, true] {
        let tmp = TempDir::new().unwrap();
        let snap = repo_snapshot_at(tmp.path(), "repo", "main");
        std::fs::create_dir_all(&snap.git_dir).unwrap();
        let file = snap.git_dir.join("jbgit-commit-draft");
        std::fs::write(&file, "old draft").unwrap();
        let mut ts = TestSession::new(test_state(tmp.path().to_path_buf()));
        ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
        ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
        ts.send_event(Event::Paste("x".into()));
        if clear {
            ts.dispatch(Action::CommitEditorBackspace);
        }
        ts.deliver_engine_event(EngineEvent::CommitFilesLoaded {
            draft: Some("old draft".into()),
            history: None,
        });
        ts.deliver_engine_event(loaded(snap));
        assert_eq!(
            ts.state().stage_workbench.editor().text(),
            if clear { "" } else { "x" }
        );
        ts.session.prepare_unbind();
        if clear {
            assert!(!file.exists());
        } else {
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "x");
        }
    }
}

#[test]
fn late_history_preserves_commit_made_during_first_load() {
    let tmp = TempDir::new().unwrap();
    let snap = repo_snapshot_at(tmp.path(), "repo", "main");
    std::fs::create_dir_all(&snap.git_dir).unwrap();
    let file = snap.common_dir.join("jbgit-commit-history");
    std::fs::write(&file, "old").unwrap();
    let mut ts = TestSession::new(test_state(tmp.path().to_path_buf()));
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    ts.send_event(Event::Paste("latest".into()));
    ts.deliver_engine_event(EngineEvent::CommitCompleted(jbgit_engine::CommitOutcome {
        success: true,
        commit_oid: Some(oid(1)),
        short_sha: Some("0101010".into()),
        summary: "Committed".into(),
        error_output: None,
        and_push: false,
        preserved_message: None,
    }));
    ts.deliver_engine_event(EngineEvent::CommitFilesLoaded {
        draft: Some("stale".into()),
        history: Some("old".into()),
    });
    ts.deliver_engine_event(loaded(snap));
    assert_eq!(
        ts.state().stage_workbench.commit_history_candidates(None),
        vec!["latest", "old"]
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), "latest\n---\nold");
}

#[test]
fn drafts_are_saved_and_restored_per_repository() {
    let a = TempDir::new().unwrap();
    let wt = TempDir::new().unwrap();
    let main_snap = repo_snapshot_at(a.path(), "jbgit", "main");
    // A linked worktree: own git_dir, shared common_dir.
    let mut wt_snap = repo_snapshot_at(wt.path(), "jbgit-feature", "feature/dag-layout");
    wt_snap.common_dir = a.path().join(".git");
    wt_snap.git_dir = a
        .path()
        .join(".git")
        .join("worktrees")
        .join("jbgit-feature");
    std::fs::create_dir_all(&wt_snap.git_dir).unwrap();
    std::fs::create_dir_all(&main_snap.git_dir).unwrap();

    let mut ts = TestSession::new(test_state(a.path().to_path_buf()));
    ts.deliver_engine_event(loaded(main_snap.clone()));
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    ts.send_event(Event::Paste("feat: main draft".into()));

    // Switching flushes the pending draft synchronously.
    ts.session.prepare_unbind();
    let main_draft = main_snap.git_dir.join("jbgit-commit-draft");
    assert_eq!(
        std::fs::read_to_string(&main_draft).unwrap(),
        "feat: main draft"
    );

    ts.session.rebind(test_state(wt.path().to_path_buf()), true);
    ts.deliver_engine_event(loaded(wt_snap.clone()));
    assert_eq!(ts.state().stage_workbench.editor().text(), "");
    let text = screen_text(&ts.render(120, 30));
    assert!(
        text.contains("jbgit-feature") && text.contains("feature/dag-layout"),
        "{text}"
    );
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    ts.dispatch(Action::FocusPane(PaneId::CommitMessageEditor));
    ts.send_event(Event::Paste("fix: worktree draft".into()));
    ts.session.prepare_unbind();
    assert_eq!(
        std::fs::read_to_string(wt_snap.git_dir.join("jbgit-commit-draft")).unwrap(),
        "fix: worktree draft"
    );

    // Back to the main repository: its draft comes back, untouched.
    ts.session.rebind(test_state(a.path().to_path_buf()), true);
    ts.deliver_engine_event(EngineEvent::CommitFilesLoaded {
        draft: Some(std::fs::read_to_string(&main_draft).unwrap()),
        history: None,
    });
    ts.deliver_engine_event(loaded(main_snap));
    assert_eq!(
        ts.state().stage_workbench.editor().text(),
        "feat: main draft"
    );
    let text = screen_text(&ts.render(120, 30));
    assert!(
        text.contains("jbgit") && !text.contains("jbgit-feature"),
        "{text}"
    );
}

#[test]
fn switch_guards_confirm_running_work_and_reject_bad_targets() {
    let (root, snap) = worktree_fixture();
    let feature = snap.worktrees[1].path.clone();
    let mut ts = TestSession::with_snapshot(snap.clone());

    // Same repository / subdirectory-free target → notice only.
    ts.dispatch(Action::SwitchRepository(snap.workdir.clone()));
    assert!(ts.session.take_repo_switch_request().is_none());

    // Missing path → error, dropped from the recent list.
    let missing = root.path().join("nope");
    ts.state_mut().recent_repos.record(&missing, "nope");
    ts.dispatch(Action::SwitchRepository(missing.clone()));
    assert!(ts.session.take_repo_switch_request().is_none());
    assert!(
        ts.state()
            .status_notice
            .as_deref()
            .is_some_and(|s| !s.is_empty()),
        "missing path is reported in status_notice"
    );
    assert!(ts.state().is_status_notice_error());
    assert!(ts.state().notification.is_none());
    assert!(ts.state().recent_repos.entries().is_empty());

    // A running operation asks first.
    ts.state_mut().git_ops_running = 1;
    ts.dispatch(Action::SwitchRepository(feature.clone()));
    assert!(ts.session.take_repo_switch_request().is_none());
    let text = screen_text(&ts.render(120, 30));
    assert!(text.contains("Switch Repository?"), "{text}");
    assert!(text.contains("A Git operation is still running"), "{text}");
    // Cancel is the default button.
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(ts.session.take_repo_switch_request(), Some(feature.clone()));

    // Unsaved conflict-resolver choices block the switch outright.
    ts.state_mut().git_ops_running = 0;
    let mut doc = jbgit_core::ConflictDocument::parse(
        "a.txt",
        "<<<<<<< ours\na\n=======\nb\n>>>>>>> theirs\n",
        None,
        None,
    );
    doc.set_choice(0, jbgit_core::ConflictChoice::Ours);
    ts.state_mut()
        .modal_stack
        .push(ModalLayer::ConflictResolver(Box::new(
            crate::app::ConflictMergeState {
                path: "a.txt".into(),
                doc: Some(doc),
                selected_block: 0,
                scroll: Default::default(),
                h_scroll: 0,
                show_base: false,
                inline_editor: None,
                externally_resolved: false,
            },
        )));
    ts.dispatch(Action::SwitchRepository(feature.clone()));
    assert!(ts.session.take_repo_switch_request().is_none());
    assert!(
        ts.state()
            .status_notice
            .as_deref()
            .is_some_and(|n| n.contains("conflict merge")),
        "{:?}",
        ts.state().status_notice
    );
    ts.state_mut().modal_stack.truncate(0);

    // Nothing pending → switches right away.
    ts.dispatch(Action::SwitchRepository(feature.clone()));
    assert_eq!(ts.session.take_repo_switch_request(), Some(feature));
}

#[test]
fn repo_switcher_lists_recent_worktrees_and_submodules_and_switches() {
    let (root, mut snap) = worktree_fixture();
    let other = root.path().join("other-repo");
    let missing = root.path().join("deleted-repo");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::create_dir_all(&missing).unwrap();
    std::fs::create_dir_all(snap.workdir.join("libs/sub/.git")).unwrap();
    snap.submodules = vec!["libs/sub".into(), "libs/uninitialized".into()];

    let store_dir = TempDir::new().unwrap();
    let store_file = store_dir.path().join("recent-repos.toml");
    {
        let mut store = RecentRepos::load(store_file.clone());
        store.record(&missing, "deleted-repo");
        store.record(&other, "other-repo");
        store.record(&snap.workdir, "jbgit");
    }
    std::fs::remove_dir_all(&missing).unwrap();

    let mut ts = TestSession::with_snapshot(snap.clone());
    ts.state_mut().recent_repos = RecentRepos::load(store_file);

    // `O` opens it; the missing repository is pruned and reported.
    ts.send_key(KeyCode::Char('O'), KeyModifiers::SHIFT);
    let rs = match ts.state().modal_stack.last() {
        Some(ModalLayer::RepoSwitcher(rs)) => rs.as_ref().clone(),
        other => panic!("expected switcher, got {other:?}"),
    };
    let listed: Vec<(SwitcherSource, &str)> = rs
        .items
        .iter()
        .map(|i| (i.source, i.name.as_str()))
        .collect();
    assert_eq!(
        listed,
        vec![
            (SwitcherSource::Worktree, "jbgit-feature"),
            (SwitcherSource::Submodule, "libs/sub"),
            (SwitcherSource::Recent, "other-repo"),
        ],
        "project-local worktrees and submodules appear before global recent repos"
    );
    assert!(
        ts.state()
            .status_notice
            .as_deref()
            .is_some_and(|n| n.contains("deleted-repo")),
        "{:?}",
        ts.state().status_notice
    );
    let text = screen_text(&ts.render(120, 30));
    assert!(text.contains("Switch Repository"), "{text}");
    assert!(text.contains("feature/dag-layout"), "{text}");
    assert!(
        text.contains("────────"),
        "expected divider between local and recent:\n{text}"
    );

    // Type to filter, Enter switches.
    ts.type_str("jbgit-feature");
    let text = screen_text(&ts.render(120, 30));
    assert!(!text.contains("other-repo"), "{text}");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        ts.session.take_repo_switch_request(),
        Some(snap.worktrees[1].path.clone())
    );
    assert!(ts.state().modal_stack.is_empty());

    // Del does nothing on project-local items, and forgets a recent entry once selected.
    ts.dispatch(Action::OpenRepoSwitcher);
    ts.send_key(KeyCode::Delete, KeyModifiers::NONE);
    assert!(
        ts.state()
            .recent_repos
            .entries()
            .iter()
            .any(|e| e.name == "other-repo")
    );
    ts.send_key(KeyCode::Down, KeyModifiers::NONE);
    ts.send_key(KeyCode::Down, KeyModifiers::NONE);
    ts.send_key(KeyCode::Delete, KeyModifiers::NONE);
    assert!(
        ts.state()
            .recent_repos
            .entries()
            .iter()
            .all(|e| e.name != "other-repo")
    );

    // Ctrl+O accepts paths that take multiple turns to type.
    let long_path = other.join("a".repeat(crate::session::MAX_COALESCE_EVENTS));
    std::fs::create_dir(&long_path).unwrap();
    ts.send_key(KeyCode::Char('o'), KeyModifiers::CONTROL);
    assert!(matches!(top_dialog(&ts), Dialog::Input(_)));
    ts.type_str(&long_path.display().to_string());
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(ts.session.take_repo_switch_request(), Some(long_path));

    // Clicking the repository name in the header opens the switcher.
    ts.render(120, 30);
    let (col, row) = ts
        .hit_center_of(|t| matches!(t, crate::hit_test::HitTarget::HeaderRepoName))
        .expect("header repo name hit target");
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), col, row);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::RepoSwitcher(_))
    ));
}

#[test]
fn worktrees_modal_drives_open_lock_remove_prune_and_new() {
    let (_root, snap) = worktree_fixture();
    let feature = snap.worktrees[1].path.clone();
    let mut ts = TestSession::with_snapshot(snap.clone());

    // `W` opens on the current working tree.
    ts.send_key(KeyCode::Char('W'), KeyModifiers::SHIFT);
    assert_eq!(worktrees_selected(&ts), 0);
    let text = screen_text(&ts.render(130, 32));
    assert!(text.contains("Working Trees"), "{text}");
    assert!(text.contains("● jbgit"), "{text}");
    assert!(text.contains("[main]"), "{text}");
    assert!(text.contains("[locked: usb]"), "{text}");
    assert!(text.contains("[prunable]"), "{text}");
    assert!(text.contains("(detached)"), "{text}");

    // The current / main tree can be neither removed nor locked.
    key(&mut ts, 'd');
    key(&mut ts, 'l');
    assert!(ts.take_git_ops().is_empty());

    // Locked feature tree: remove refused, `l` unlocks.
    key(&mut ts, 'j');
    key(&mut ts, 'd');
    assert!(ts.take_git_ops().is_empty());
    assert!(
        ts.state()
            .status_notice
            .as_deref()
            .is_some_and(|n| n.contains("unlock"))
    );
    key(&mut ts, 'l');
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::UnlockWorktree {
            path: feature.clone()
        }]
    );

    // Once unlocked: lock asks for a reason, remove asks, dirty → force.
    let mut unlocked = snap.clone();
    unlocked.worktrees[1].locked = None;
    ts.deliver_engine_event(loaded(unlocked));
    key(&mut ts, 'l');
    ts.type_str("on usb");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::LockWorktree {
            path: feature.clone(),
            reason: Some("on usb".into()),
        }]
    );
    key(&mut ts, 'd');
    let text = screen_text(&ts.render(130, 32));
    assert!(text.contains("Remove Worktree 'jbgit-feature'?"), "{text}");
    assert!(
        text.contains("Branch 'feature/dag-layout' is kept."),
        "{text}"
    );
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let remove = GitOp::RemoveWorktree {
        path: feature.clone(),
        force: false,
    };
    assert_eq!(ts.take_git_ops(), vec![remove.clone()]);
    let mut dirty = GitOpOutcome::ok(remove);
    dirty.success = false;
    dirty.failure = Some(GitFailure::WorktreeDirty);
    ts.deliver_engine_event(EngineEvent::GitOpFinished(dirty));
    let text = screen_text(&ts.render(130, 32));
    assert!(text.contains("Worktree Has Local Changes"), "{text}");
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::RemoveWorktree {
            path: feature.clone(),
            force: true,
        }]
    );

    // Prune.
    key(&mut ts, 'p');
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(ts.take_git_ops(), vec![GitOp::PruneWorktrees]);

    // Enter opens the selected (non-current) tree through a repository switch
    // (the operations above never reported back, so finish them first).
    ts.state_mut().git_ops_running = 0;
    key(&mut ts, 'g');
    key(&mut ts, 'j');
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(ts.session.take_repo_switch_request(), Some(feature));
}

#[test]
fn new_worktree_flow_defaults_path_and_reports_in_header() {
    let (root, snap) = worktree_fixture();
    let mut ts = TestSession::with_snapshot(snap);
    ts.dispatch(Action::OpenWorktrees);

    // New → new branch from HEAD → name → default sibling path.
    key(&mut ts, 'n');
    let text = screen_text(&ts.render(130, 32));
    assert!(text.contains("New branch from HEAD"), "{text}");
    assert!(text.contains("Existing branch"), "{text}");
    assert!(text.contains("Detached HEAD at"), "{text}");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    ts.type_str("feature/login");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let expected = root.path().join("jbgit-feature-login");
    assert_eq!(dialog_input_value(&ts), expected.display().to_string());
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let add = GitOp::AddWorktree {
        path: expected.clone(),
        branch: WorktreeBranch::New {
            name: "feature/login".into(),
            start: "HEAD".into(),
        },
        force: false,
    };
    assert_eq!(ts.take_git_ops(), vec![add.clone()]);

    // An occupied path is rejected.
    ts.dispatch(Action::PromptNewWorktree { at: None });
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    ts.type_str("x");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    clear_input(&mut ts);
    ts.type_str(&root.path().join("jbgit").display().to_string());
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(ts.take_git_ops().is_empty());
    let text = screen_text(&ts.render(130, 32));
    assert!(text.contains("already exists"), "{text}");
    ts.send_key(KeyCode::Esc, KeyModifiers::NONE);

    // Success announces creation in the header status_notice without hijacking the footer.
    std::fs::create_dir_all(&expected).unwrap();
    ts.deliver_engine_event(EngineEvent::GitOpFinished(GitOpOutcome::ok(add)));
    let text = screen_text(&ts.render(130, 32));
    assert!(
        text.contains("Created worktree 'jbgit-feature-login'"),
        "{text}"
    );
    assert!(ts.state().notification.is_none());

    // Existing branch: only branches free of every worktree are accepted.
    ts.state_mut().modal_stack.truncate(0);
    ts.dispatch(Action::PromptNewWorktree { at: None });
    ts.send_key(KeyCode::Down, KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    clear_input(&mut ts);
    ts.type_str("feature/dag-layout");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let text = screen_text(&ts.render(130, 32));
    assert!(text.contains("not a local branch free"), "{text}");
    clear_input(&mut ts);
    ts.type_str("bugfix/unmerged");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::AddWorktree {
            path: root.path().join("jbgit-bugfix-unmerged"),
            branch: WorktreeBranch::Existing("bugfix/unmerged".into()),
            force: false,
        }]
    );
}

#[test]
fn branches_checked_out_elsewhere_link_to_their_worktree() {
    let (_root, snap) = worktree_fixture();
    let feature = snap.worktrees[1].path.clone();
    let mut ts = TestSession::with_snapshot(snap);

    // Popup marks the branch and lists the Working Trees entry.
    let rows = build_popup_rows(ts.state(), "");
    let marked = rows
        .iter()
        .find_map(|r| match r {
            PopupRow::Branch(b) if b.name == "feature/dag-layout" => Some(b.worktree.clone()),
            _ => None,
        })
        .expect("feature row");
    assert_eq!(marked.as_deref(), Some("jbgit-feature"));
    assert!(rows.contains(&PopupRow::Worktrees));
    ts.dispatch(Action::OpenBranchesPopup {
        query: String::new(),
    });
    let text = screen_text(&ts.render(130, 32));
    assert!(text.contains("⎇ jbgit-feature"), "{text}");
    ts.state_mut().modal_stack.truncate(0);

    // Log Branches Pane also marks the branch checked out in a linked worktree:
    // at 140 cols it elides the badge before crushing the branch name; at wider
    // widths the full worktree name renders beside the branch name.
    ts.dispatch(Action::SwitchTab(jbgit_core::WorkspaceTab::Log));
    let log_text_140 = screen_text(&ts.render(140, 32));
    assert!(
        log_text_140.contains("dag-la") && log_text_140.contains("⎇"),
        "{log_text_140}"
    );
    let log_text_wide = screen_text(&ts.render(220, 32));
    assert!(
        log_text_wide.contains("dag-layout") && log_text_wide.contains("⎇ jbgit-feature"),
        "{log_text_wide}"
    );

    // Checkout is disabled with the reason; "Open in Worktree" switches.
    let items = crate::menus::branch_menu_items(
        ts.state(),
        "feature/dag-layout",
        jbgit_core::RefKind::LocalBranch,
    );
    let checkout = find_item(&items, "Checkout");
    assert!(
        checkout
            .disabled_reason
            .as_deref()
            .is_some_and(|r| r.contains("jbgit-feature")),
        "{checkout:?}"
    );
    let open = find_item(&items, "Open in Worktree 'jbgit-feature'");
    assert!(matches!(
        item_run_actions(open).as_slice(),
        [Action::SwitchRepository(p)] if *p == feature
    ));
    // A free branch offers "New Worktree…" instead.
    let items = crate::menus::branch_menu_items(
        ts.state(),
        "bugfix/unmerged",
        jbgit_core::RefKind::LocalBranch,
    );
    find_item(&items, "New Worktree…");

    // Git refusing a checkout for that reason offers to open the worktree.
    let op = GitOp::Checkout {
        target: "feature/dag-layout".into(),
        detach: false,
    };
    let mut failed = GitOpOutcome::ok(op);
    failed.success = false;
    failed.failure = Some(GitFailure::BranchCheckedOutInWorktree {
        branch: "feature/dag-layout".into(),
        path: feature.display().to_string(),
    });
    ts.deliver_engine_event(EngineEvent::GitOpFinished(failed));
    let text = screen_text(&ts.render(130, 32));
    assert!(text.contains("Branch Checked Out Elsewhere"), "{text}");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(ts.session.take_repo_switch_request(), Some(feature));

    // Log commit menu: "New Worktree from Here…" (new branch / detached).
    let items = crate::menus::log_commit_menu_items(ts.state());
    let item = find_item(&items, "New Worktree from Here…");
    ts.dispatch_many(item_run_actions(item));
    let text = screen_text(&ts.render(130, 32));
    assert!(text.contains("New branch from"), "{text}");
    assert!(text.contains("Detached HEAD at"), "{text}");
    assert!(!text.contains("Existing branch"), "{text}");
}

#[test]
fn worktrees_are_hidden_on_old_git() {
    let (_root, snap) = worktree_fixture();
    let mut ts = TestSession::with_snapshot(snap);
    ts.state_mut().git_version = GitVersion::parse("git version 2.16.2");
    ts.send_key(KeyCode::Char('W'), KeyModifiers::SHIFT);
    assert!(ts.state().modal_stack.is_empty());
    assert!(
        ts.state()
            .status_notice
            .as_deref()
            .is_some_and(|n| n.contains("2.17") && n.contains("2.16.2")),
        "{:?}",
        ts.state().status_notice
    );
    assert!(!build_popup_rows(ts.state(), "").contains(&PopupRow::Worktrees));
    let items = crate::menus::log_commit_menu_items(ts.state());
    assert!(items.iter().all(|i| !i.label.contains("Worktree")));
    let items = crate::menus::branch_menu_items(
        ts.state(),
        "bugfix/unmerged",
        jbgit_core::RefKind::LocalBranch,
    );
    assert!(items.iter().all(|i| !i.label.contains("Worktree")));
}

#[test]
fn rebind_carries_terminal_state_and_records_recent_repository() {
    let a = TempDir::new().unwrap();
    let b = TempDir::new().unwrap();
    let mut ts = TestSession::new(test_state(a.path().to_path_buf()));
    ts.render(100, 30);
    let area = ts.state().terminal_area;
    ts.state_mut().git_version = Some(GitVersion::new(2, 45, 0));
    ts.session.prepare_unbind();
    ts.session.rebind(test_state(b.path().to_path_buf()), false);
    assert_eq!(ts.state().terminal_area, area);
    assert_eq!(ts.state().git_version, Some(GitVersion::new(2, 45, 0)));
    let recent: Vec<PathBuf> = ts
        .state()
        .recent_repos
        .entries()
        .iter()
        .map(|e| e.path.clone())
        .collect();
    assert_eq!(recent, vec![b.path().to_path_buf()]);
    // Writes outliving the 5 s unbind timeout are reported in header status_notice.
    assert!(
        ts.state()
            .status_notice
            .as_deref()
            .is_some_and(|s| s.contains("background")),
        "{:?}",
        ts.state().status_notice
    );
    assert!(ts.state().is_status_notice_error());
    assert!(ts.state().notification.is_none());
}

#[test]
fn header_repo_switcher_shows_dropdown_caret_and_hover_without_auto_popup() {
    let (_root, snap) = worktree_fixture();
    let mut ts = TestSession::with_snapshot(snap);

    let buf = ts.render(120, 30);
    let header_line: String = (0..120).map(|x| buf[(x, 0)].symbol()).collect();
    assert!(header_line.contains(" jbgit ▾ "), "{header_line}");

    let repo_rect = ts
        .state()
        .hit_registry
        .find(|t| *t == crate::hit_test::HitTarget::HeaderRepoName)
        .expect("header repo hit region")
        .rect;
    let branch_rect = ts
        .state()
        .hit_registry
        .find(|t| *t == crate::hit_test::HitTarget::BranchWidgetPill)
        .expect("branch widget hit region")
        .rect;
    // 1-column visual gap separates the repo switcher from the branch pill.
    assert_eq!(branch_rect.x, repo_rect.right() + 1);

    let caret_x = repo_rect.right() - 2;
    assert_eq!(buf[(caret_x, 0)].symbol(), "▾");
    assert_eq!(buf[(caret_x, 0)].fg, ts.state().theme.fg_muted);
    assert_eq!(buf[(caret_x, 0)].bg, ts.state().theme.bg_panel);

    // Hovering highlights the repo switcher without popping up any dropdown/tooltip.
    ts.send_mouse(MouseEventKind::Moved, repo_rect.x + 1, repo_rect.y);
    let hovered_buf = ts.render(120, 30);
    assert_eq!(hovered_buf[(caret_x, 0)].fg, ts.state().theme.fg_bright);
    assert_eq!(hovered_buf[(caret_x, 0)].bg, ts.state().theme.bg_hover);
    assert!(ts.state().modal_stack.is_empty());
    let text = screen_text(&hovered_buf);
    assert!(!text.contains("Switch Repository"), "{text}");

    // Pure single repo also renders the subtle dropdown caret.
    let single_dir = TempDir::new().unwrap();
    let mut single_snap = RepoSnapshot {
        repo_name: "solo".into(),
        workdir: single_dir.path().to_path_buf(),
        ..RepoSnapshot::default()
    };
    single_snap.head_branch = Some("main".into());
    let mut solo_ts = TestSession::with_snapshot(single_snap);
    let solo_buf = solo_ts.render(120, 30);
    let solo_header: String = (0..120).map(|x| solo_buf[(x, 0)].symbol()).collect();
    assert!(solo_header.contains(" solo ▾ "), "{solo_header}");
}

#[test]
fn submodule_rebind_records_parent_instead_and_exposes_parent_tag() {
    let tmp = TempDir::new().unwrap();
    let parent = tmp.path().join("all2api");
    let sub = parent.join("third_party").join("qoder2api");
    let other = tmp.path().join("jGit");

    std::fs::create_dir_all(parent.join(".git/modules/third_party/qoder2api")).unwrap();
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(other.join(".git")).unwrap();
    std::fs::write(
        sub.join(".git"),
        "gitdir: ../../.git/modules/third_party/qoder2api\n",
    )
    .unwrap();

    // Binding the submodule records its parent in recent_repos, never the submodule itself.
    let mut ts = TestSession::new(test_state(other.clone()));
    ts.state_mut().on_repository_bound(None);
    ts.session.prepare_unbind();
    ts.session.rebind(test_state(sub.clone()), true);
    let recent_paths: Vec<PathBuf> = ts
        .state()
        .recent_repos
        .entries()
        .iter()
        .map(|e| e.path.clone())
        .collect();
    assert_eq!(recent_paths, vec![parent.clone(), other.clone()]);

    // Inside the submodule, switcher lists Parent first, separated from global Recent.
    ts.dispatch(Action::OpenRepoSwitcher);
    let rs = match ts.state().modal_stack.last() {
        Some(ModalLayer::RepoSwitcher(rs)) => rs.as_ref().clone(),
        other => panic!("expected switcher, got {other:?}"),
    };
    let listed: Vec<(SwitcherSource, &str)> = rs
        .items
        .iter()
        .map(|i| (i.source, i.name.as_str()))
        .collect();
    assert_eq!(
        listed,
        vec![
            (SwitcherSource::Parent, "all2api"),
            (SwitcherSource::Recent, "jGit"),
        ]
    );
    let text = screen_text(&ts.render(120, 30));
    assert!(text.contains("parent"), "{text}");
    assert!(text.contains("recent"), "{text}");
    assert!(text.contains("────────"), "{text}");
}

#[tokio::test]
async fn branch_settings_writer_keeps_the_latest_menu_mouse_and_options_snapshot() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("jbgit-branches-panel");
    let mut ts = TestSession::with_snapshot(super::snapshot());
    ts.state_mut().log.branches.load_settings(path.clone());
    ts.dispatch(Action::FocusPane(PaneId::LogBranchesTree));
    for _ in 0..8 {
        let branches = &ts.state().log.branches;
        let row = branches
            .rows
            .iter()
            .position(|r| branches.model.nodes[r.node].key == "local")
            .unwrap();
        ts.dispatch(Action::SelectBranchRow(row));
        ts.render(170, 40);
        ts.send_key(KeyCode::Char('.'), KeyModifiers::NONE);
        ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(
            ts.state().log.branches.selected_row().unwrap().expanded,
            Some(false)
        );
        ts.render(170, 40);
        let (x, y) = ts
            .hit_center_of(
                |hit| matches!(hit, crate::hit_test::HitTarget::BranchTreeToggle { row: idx } if *idx == row),
            )
            .unwrap();
        ts.send_mouse(MouseEventKind::Down(MouseButton::Left), x, y);
        assert_eq!(
            ts.state().log.branches.selected_row().unwrap().expanded,
            Some(true)
        );
        ts.dispatch(Action::BranchesToggleShowTags);
        ts.dispatch(Action::BranchesToggleNavigateOnSelect);
        ts.dispatch(Action::ToggleFavoriteRef {
            full: "refs/heads/main".into(),
            short: "main".into(),
        });
    }
    ts.dispatch(Action::BranchesToggleShowTags);
    ts.dispatch(Action::BranchesToggleNavigateOnSelect);
    ts.dispatch(Action::ToggleFavoriteRef {
        full: "refs/heads/main".into(),
        short: "main".into(),
    });

    // The switch/exit barrier completes after the last snapshot is on disk.
    assert!(ts.session.flush_branch_settings().await);
    let saved = std::fs::read_to_string(path).unwrap();
    let branches = &ts.state().log.branches;
    assert_eq!(saved, branches.settings.serialize());
    assert!(branches.settings.expansion.is_expanded("local"));
    assert!(branches.settings.navigate_on_select);
    assert!(!branches.settings.options.show_tags);
    assert!(ts.take_git_ops().is_empty());
}

#[tokio::test]
async fn first_snapshot_uses_branch_settings_from_each_background_binding() {
    let root = TempDir::new().unwrap();
    let mut ts = TestSession::new(test_state(root.path().to_owned()));
    for (name, expected) in [("first", true), ("second", false)] {
        let path = root.path().join(name);
        let dir = path.clone();
        let (repo, state, file) = tokio::task::spawn_blocking(move || {
            let loc = jbgit_engine::init_repository_sync(&dir, None).unwrap();
            let file = loc.common_dir.join("jbgit-branches-panel");
            std::fs::write(&file, format!("navigate_on_select={expected}")).unwrap();
            let (repo, state) = crate::session::RepoSession::bind_location(loc, None);
            (repo, state, file)
        })
        .await
        .unwrap();
        assert!(repo.handle.is_some());
        ts.session.prepare_unbind();
        ts.session.rebind(state, true);
        // A second read while handling the snapshot would observe the opposite setting.
        std::fs::write(&file, format!("navigate_on_select={}", !expected)).unwrap();
        ts.deliver_engine_event(loaded(repo_snapshot_at(&path, name, "main")));
        assert_eq!(
            ts.state().log.branches.settings.navigate_on_select,
            expected
        );
        assert!(repo.unbind().await);
    }
}
