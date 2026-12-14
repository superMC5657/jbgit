use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use jbgit_core::{
    AmendCommitPreview, BlameBundle, BlameKey, BlameOptions, CommitChangesBundle, DetailsKey,
    DiffContext, DiffLineKind, FileDiff, FileDiffKey, FileHistoryBundle, FileHistoryKey,
    FileModeChange, FileStatusKind, GIT_MODE_EXECUTABLE, GIT_MODE_REGULAR, GIT_MODE_SYMLINK,
    LineSelection, MAX_DIFF_FILE_BYTES, NO_NEWLINE_LINE_TEXT, Oid, RefKind, RefreshScope,
    RepoSnapshot, RepositoryState, RequestSlotId, StageNodeKind, StageStatusSnapshot, StageTarget,
};
use jbgit_engine::{
    BlameFailureKind, CommitOutcome, CommitRequest, EngineBackend, EngineEvent, EngineHandle,
    EngineSupervisor, RecordingEngineBackend, RepoLocation, StageDiffKey, StageDiffSide,
    TaskRequest, ThreeDocStageDiff, probe_commit_precheck_sync,
};
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;

fn git_output(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("LC_ALL", "C")
        .env("GIT_AUTHOR_NAME", "Test User")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test User")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("failed to execute git")
}

fn git(dir: &Path, args: &[&str]) {
    let output = git_output(dir, args);
    assert!(
        output.status.success(),
        "git {:?} failed: stdout={}, stderr={}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_lines_sorted(dir: &Path, args: &[&str]) -> Vec<String> {
    let out = git_output(dir, args);
    assert!(
        out.status.success(),
        "git {:?} failed: stdout={}, stderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let mut lines: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect();
    lines.sort();
    lines
}

fn rev(dir: &Path, spec: &str) -> Oid {
    let out = Command::new("git")
        .args(["rev-parse", spec])
        .current_dir(dir)
        .output()
        .expect("git rev-parse");
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

async fn recv_matching<T>(
    rx: &mut UnboundedReceiver<EngineEvent>,
    mut predicate: impl FnMut(EngineEvent) -> Option<T>,
) -> T {
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(ev) = rx.recv().await {
            if let Some(val) = predicate(ev) {
                return val;
            }
        }
        panic!("engine event channel closed before expected event");
    })
    .await
    .expect("timed out waiting for engine event")
}

async fn fetch_snapshot(
    handle: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
) -> Arc<RepoSnapshot> {
    let epoch = handle.request_repo_snapshot();
    recv_matching(rx, |ev| match ev {
        EngineEvent::RepoSnapshotLoaded { snapshot, epoch: e } if e == epoch => Some(snapshot),
        _ => None,
    })
    .await
}

async fn fetch_stage_status(
    handle: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    include_ignored: bool,
) -> Arc<StageStatusSnapshot> {
    let epoch = handle.request_stage_status(include_ignored);
    recv_matching(rx, |ev| match ev {
        EngineEvent::StageStatusLoaded { status, epoch: e } if e == epoch => Some(status),
        _ => None,
    })
    .await
}

async fn wait_stage_mutation(rx: &mut UnboundedReceiver<EngineEvent>) {
    recv_matching(rx, |ev| match ev {
        EngineEvent::ExternalFsChanged(scope) if scope.needs_stage_refresh() => Some(()),
        EngineEvent::Error(e) => panic!("unexpected engine error: {e}"),
        _ => None,
    })
    .await
}

fn stage_target(path: &str, group_kind: StageNodeKind, status_kind: FileStatusKind) -> StageTarget {
    StageTarget {
        path: path.to_string(),
        old_path: None,
        status_kind,
        group_kind,
        is_submodule: false,
    }
}

async fn fetch_commit_details(
    handle: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    slot: RequestSlotId,
    key: DetailsKey,
) -> Arc<CommitChangesBundle> {
    let epoch = handle.request_commit_details(slot, key);
    recv_matching(rx, |ev| match ev {
        EngineEvent::CommitDetailsLoaded {
            slot: s,
            bundle,
            epoch: e,
        } if s == slot && e == epoch => Some(bundle),
        _ => None,
    })
    .await
}

async fn fetch_file_diff(
    handle: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    slot: RequestSlotId,
    key: FileDiffKey,
    known_oids: Option<(Option<Oid>, Option<Oid>)>,
) -> Arc<FileDiff> {
    let epoch = handle.request_file_diff_with_oids(slot, key, known_oids);
    recv_matching(rx, |ev| match ev {
        EngineEvent::FileDiffLoaded {
            slot: s,
            diff,
            epoch: e,
        } if s == slot && e == epoch => Some(diff),
        _ => None,
    })
    .await
}

async fn fetch_file_history(
    handle: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    key: FileHistoryKey,
) -> Arc<FileHistoryBundle> {
    let epoch = handle.request_file_history(key);
    recv_matching(rx, |ev| match ev {
        EngineEvent::FileHistoryLoaded { bundle, epoch: e } if e == epoch => Some(bundle),
        _ => None,
    })
    .await
}

async fn fetch_blame(
    handle: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    key: BlameKey,
) -> Result<Arc<BlameBundle>, (BlameFailureKind, String)> {
    let epoch = handle.request_blame(key);
    recv_matching(rx, |ev| match ev {
        EngineEvent::ConsoleStarted(_) => {
            panic!("read-only blame must not emit ConsoleStarted");
        }
        EngineEvent::BlameLoaded { bundle, epoch: e } if e == epoch => Some(Ok(bundle)),
        EngineEvent::BlameFailed {
            kind,
            message,
            epoch: e,
            ..
        } if e == epoch => Some(Err((kind, message))),
        _ => None,
    })
    .await
}

async fn fetch_stage_diff(
    handle: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    key: StageDiffKey,
) -> Arc<ThreeDocStageDiff> {
    let epoch = handle.request_stage_file_diff(key);
    recv_matching(rx, |ev| match ev {
        EngineEvent::StageFileDiffLoaded { diff, epoch: e } if e == epoch => Some(diff),
        _ => None,
    })
    .await
}

async fn fetch_amend_preview(
    handle: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
) -> Option<AmendCommitPreview> {
    let epoch = handle.request_amend_preview();
    recv_matching(rx, |ev| match ev {
        EngineEvent::AmendPreviewLoaded { preview, epoch: e } if e == epoch => Some(preview),
        _ => None,
    })
    .await
}

async fn exec_commit(
    handle: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    id: u64,
    request: CommitRequest,
) -> CommitOutcome {
    let _ = handle.dispatch(TaskRequest::ExecuteCommit { id, request });
    recv_matching(rx, |ev| match ev {
        EngineEvent::CommitCompleted(o) => Some(o),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn unborn_empty_repo_and_stage_status() {
    let tmp = TempDir::new().unwrap();
    git(tmp.path(), &["init", "-b", "main"]);
    fs::write(tmp.path().join("hello.txt"), "hello\n").unwrap();

    let loc = RepoLocation::discover(tmp.path()).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let snap = fetch_snapshot(&handle, &mut rx).await;
    assert!(snap.is_unborn_head);
    assert_eq!(snap.head_branch.as_deref(), Some("main"));
    assert_eq!(snap.state, RepositoryState::Clean);
    assert!(snap.commits.is_empty());

    let stage = fetch_stage_status(&handle, &mut rx, false).await;
    assert_eq!(stage.untracked.len(), 1);
    assert_eq!(stage.untracked[0].path, "hello.txt");
}

#[tokio::test]
async fn branches_tags_and_ahead_behind_counts() {
    let remote_dir = TempDir::new().unwrap();
    git(remote_dir.path(), &["init", "--bare", "-b", "main"]);

    let work_a = TempDir::new().unwrap();
    git(work_a.path(), &["init", "-b", "main"]);
    git(
        work_a.path(),
        &[
            "remote",
            "add",
            "origin",
            remote_dir.path().to_str().unwrap(),
        ],
    );
    fs::write(work_a.path().join("a.txt"), "v1\n").unwrap();
    git(work_a.path(), &["add", "."]);
    git(work_a.path(), &["commit", "-m", "initial"]);
    git(work_a.path(), &["push", "-u", "origin", "main"]);

    let work_b = TempDir::new().unwrap();
    git(
        work_b.path(),
        &["clone", remote_dir.path().to_str().unwrap(), "."],
    );
    fs::write(work_b.path().join("b.txt"), "from b\n").unwrap();
    git(work_b.path(), &["add", "."]);
    git(work_b.path(), &["commit", "-m", "remote commit"]);
    git(work_b.path(), &["push", "origin", "main"]);

    git(work_a.path(), &["fetch", "origin"]);
    fs::write(work_a.path().join("a.txt"), "v2\n").unwrap();
    git(work_a.path(), &["commit", "-am", "local 1"]);
    fs::write(work_a.path().join("a.txt"), "v3\n").unwrap();
    git(work_a.path(), &["commit", "-am", "local 2"]);

    git(work_a.path(), &["branch", "feature/ui"]);
    git(work_a.path(), &["tag", "-a", "v0.1.0", "-m", "release"]);

    let loc = RepoLocation::discover(work_a.path()).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    let snap = fetch_snapshot(&handle, &mut rx).await;

    assert!(!snap.is_unborn_head);
    assert_eq!(snap.head_branch.as_deref(), Some("main"));
    assert_eq!(snap.state, RepositoryState::Clean);

    let main_ref = snap
        .refs
        .iter()
        .find(|r| r.kind == RefKind::LocalBranch && r.name == "main")
        .expect("main branch missing");
    assert!(main_ref.is_head);
    assert_eq!(main_ref.upstream.as_deref(), Some("origin/main"));
    assert_eq!(main_ref.ahead_behind, Some((2, 1)));

    assert!(
        snap.refs
            .iter()
            .any(|r| r.kind == RefKind::LocalBranch && r.name == "feature/ui")
    );
    assert!(
        snap.refs
            .iter()
            .any(|r| r.kind == RefKind::RemoteBranch && r.name == "origin/main")
    );
    assert!(
        snap.refs
            .iter()
            .any(|r| r.kind == RefKind::Tag && r.name == "v0.1.0")
    );
    assert!(snap.commits.len() >= 4);
}

#[tokio::test]
async fn detects_rebase_conflict_state_and_progress() {
    let tmp = TempDir::new().unwrap();
    git(tmp.path(), &["init", "-b", "main"]);
    fs::write(tmp.path().join("conflict.txt"), "base\n").unwrap();
    git(tmp.path(), &["add", "."]);
    git(tmp.path(), &["commit", "-m", "base"]);

    git(tmp.path(), &["checkout", "-b", "feat"]);
    fs::write(tmp.path().join("conflict.txt"), "feat change\n").unwrap();
    git(tmp.path(), &["commit", "-am", "feat commit"]);

    git(tmp.path(), &["checkout", "main"]);
    fs::write(tmp.path().join("conflict.txt"), "main change\n").unwrap();
    git(tmp.path(), &["commit", "-am", "main commit"]);

    git(tmp.path(), &["checkout", "feat"]);
    let rebase_out = Command::new("git")
        .args(["rebase", "main"])
        .current_dir(tmp.path())
        .env("GIT_AUTHOR_NAME", "Test User")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test User")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(!rebase_out.status.success(), "expected rebase conflict");

    let loc = RepoLocation::discover(tmp.path()).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    let snap = fetch_snapshot(&handle, &mut rx).await;

    match &snap.state {
        RepositoryState::RebaseMerge { progress, branch }
        | RepositoryState::RebaseInteractive { progress, branch }
        | RepositoryState::Rebase { progress, branch } => {
            assert_eq!(*progress, Some((1, 1)));
            assert_eq!(branch.as_deref(), Some("feat"));
        }
        other => panic!("expected rebase state, got {other:?}"),
    }

    let stage = fetch_stage_status(&handle, &mut rx, false).await;
    assert_eq!(stage.conflicted.len(), 1);
    assert_eq!(stage.conflicted[0].path, "conflict.txt");
}

#[tokio::test]
async fn watcher_and_cli_console_events() {
    let tmp = TempDir::new().unwrap();
    git(tmp.path(), &["init", "-b", "main"]);
    fs::write(tmp.path().join("README.md"), "init\n").unwrap();
    git(tmp.path(), &["add", "."]);
    git(tmp.path(), &["commit", "-m", "init"]);

    let loc = RepoLocation::discover(tmp.path()).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, true).unwrap();

    if handle.git_info().is_some() {
        let _ = handle.dispatch(TaskRequest::RunGitCli {
            id: 42,
            args: vec!["status".into(), "--short".into()],
            stdin_payload: None,
            env: Vec::new(),
            is_read_only: true,
            refresh_after: RefreshScope::None,
        });

        let mut saw_started = false;
        let mut saw_finished = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !(saw_started && saw_finished) {
                match rx.recv().await {
                    Some(EngineEvent::ConsoleStarted(entry)) if entry.id == 42 => {
                        saw_started = true;
                        assert!(entry.command_line.contains("git status"));
                    }
                    Some(EngineEvent::ConsoleFinished {
                        id: 42, exit_code, ..
                    }) => {
                        assert_eq!(exit_code, 0);
                        saw_finished = true;
                    }
                    Some(_) => {}
                    None => panic!("channel closed"),
                }
            }
        })
        .await
        .expect("timed out waiting for CLI console events");
    }

    // Trigger external FS changes and verify watcher notifications arrive deterministically.
    fs::write(tmp.path().join("README.md"), "modified\n").unwrap();
    recv_matching(&mut rx, |ev| match ev {
        EngineEvent::ExternalFsChanged(scope) if scope.needs_stage_refresh() => Some(()),
        _ => None,
    })
    .await;

    git(tmp.path(), &["branch", "foo"]);
    recv_matching(&mut rx, |ev| match ev {
        EngineEvent::ExternalFsChanged(scope) if scope.needs_graph_refresh() => Some(()),
        _ => None,
    })
    .await;
}

#[tokio::test]
async fn sibling_consumer_file_diff_slots_never_cancel_each_other() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("a.txt"), "a1\n").unwrap();
    fs::write(dir.join("b.txt"), "b1\n").unwrap();
    fs::write(dir.join("c.txt"), "c1\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "c1"]);

    fs::write(dir.join("a.txt"), "a2\n").unwrap();
    fs::write(dir.join("b.txt"), "b2\n").unwrap();
    fs::write(dir.join("c.txt"), "c2\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "c2"]);
    let c2 = rev(dir, "HEAD");

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    // Interleave requests across three distinct consumer slots concurrently.
    let key_a = FileDiffKey {
        details: DetailsKey::single(c2),
        path: "a.txt".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    };
    let key_b = FileDiffKey {
        details: DetailsKey::single(c2),
        path: "b.txt".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    };
    let key_c = FileDiffKey {
        details: DetailsKey::single(c2),
        path: "c.txt".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    };

    let e_log = handle.request_file_diff(RequestSlotId::LogFileDiff, key_a.clone());
    let e_fh = handle.request_file_diff(RequestSlotId::FileHistoryDiff, key_b.clone());
    let e_stash = handle.request_file_diff(RequestSlotId::StashFileDiff, key_c.clone());

    assert_eq!(e_log, 1);
    assert_eq!(e_fh, 1);
    assert_eq!(e_stash, 1);

    let mut got_log = false;
    let mut got_fh = false;
    let mut got_stash = false;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(got_log && got_fh && got_stash) {
            match rx.recv().await {
                Some(EngineEvent::FileDiffLoaded { slot, diff, epoch }) => match slot {
                    RequestSlotId::LogFileDiff => {
                        assert_eq!(epoch, e_log);
                        assert_eq!(diff.key, key_a);
                        got_log = true;
                    }
                    RequestSlotId::FileHistoryDiff => {
                        assert_eq!(epoch, e_fh);
                        assert_eq!(diff.key, key_b);
                        got_fh = true;
                    }
                    RequestSlotId::StashFileDiff => {
                        assert_eq!(epoch, e_stash);
                        assert_eq!(diff.key, key_c);
                        got_stash = true;
                    }
                    other => panic!("unexpected slot {other:?}"),
                },
                Some(_) => {}
                None => panic!("channel closed before all three sibling diffs arrived"),
            }
        }
    })
    .await
    .expect("sibling consumer diff requests must all complete without cancelling each other");

    // Within the SAME slot, a newer request supersedes the older epoch and completes cleanly.
    let old_e = handle.request_file_diff(RequestSlotId::LogFileDiff, key_a);
    let new_e = handle.request_file_diff(RequestSlotId::LogFileDiff, key_b.clone());
    assert!(new_e > old_e);

    let final_diff = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::FileDiffLoaded {
            slot: RequestSlotId::LogFileDiff,
            diff,
            epoch,
        } if epoch == new_e => Some(diff),
        _ => None,
    })
    .await;
    assert_eq!(final_diff.key, key_b);
}

#[test]
fn recording_engine_backend_assigns_independent_per_slot_epochs() {
    let backend = RecordingEngineBackend::new();
    let e_log_1 = backend.request_file_diff(
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(Oid::ZERO),
            path: "a.rs".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    );
    let e_fh_1 = backend.request_file_diff(
        RequestSlotId::FileHistoryDiff,
        FileDiffKey {
            details: DetailsKey::single(Oid::ZERO),
            path: "b.rs".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    );
    let e_log_2 = backend.request_file_diff(
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(Oid::ZERO),
            path: "c.rs".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    );
    assert_eq!(e_log_1, 1);
    assert_eq!(e_fh_1, 1);
    assert_eq!(e_log_2, 2);
    assert_eq!(backend.latest_epoch(RequestSlotId::LogFileDiff), 2);
    assert_eq!(backend.latest_epoch(RequestSlotId::FileHistoryDiff), 1);
    assert_eq!(backend.take_recorded().len(), 3);
}

#[tokio::test]
async fn commit_details_changes_file_diff_and_path_matches() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::create_dir_all(dir.join("src/core")).unwrap();
    fs::write(dir.join("src/core/lib.rs"), "fn a() {\n    call(1);\n}\n").unwrap();
    fs::write(
        dir.join("old.txt"),
        "same content here\nline two\nline three\n",
    )
    .unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "initial"]);

    fs::write(dir.join("src/core/lib.rs"), "fn a() {\n    call(2);\n}\n").unwrap();
    git(dir, &["mv", "old.txt", "new.txt"]);
    git(dir, &["add", "."]);
    git(
        dir,
        &[
            "commit",
            "-m",
            "change call\n\nBody line.\n\nSigned-off-by: Test User <test@example.com>",
        ],
    );

    git(dir, &["checkout", "-b", "side", "HEAD~1"]);
    fs::write(dir.join("side.txt"), "side\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "side work"]);
    git(dir, &["checkout", "main"]);
    git(dir, &["merge", "--no-ff", "side", "-m", "merge side"]);

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let change = rev(dir, "HEAD~1");
    let bundle = fetch_commit_details(
        &handle,
        &mut rx,
        RequestSlotId::LogCommitDetails,
        DetailsKey::single(change),
    )
    .await;
    assert_eq!(bundle.details.len(), 1);
    assert!(bundle.details[0].message.contains("Signed-off-by"));
    assert_eq!(bundle.changes.len(), 2, "{:?}", bundle.changes);
    let lib = bundle
        .changes
        .iter()
        .find(|c| c.path == "src/core/lib.rs")
        .unwrap();
    assert_eq!(
        (lib.kind, lib.additions, lib.deletions),
        (FileStatusKind::Modified, 1, 1)
    );
    let renamed = bundle.changes.iter().find(|c| c.path == "new.txt").unwrap();
    assert_eq!(renamed.kind, FileStatusKind::Renamed);
    assert_eq!(renamed.old_path.as_deref(), Some("old.txt"));

    let merge = rev(dir, "HEAD");
    let p0 = fetch_commit_details(
        &handle,
        &mut rx,
        RequestSlotId::LogCommitDetails,
        DetailsKey::single(merge),
    )
    .await;
    assert_eq!(
        p0.changes
            .iter()
            .map(|c| c.path.as_str())
            .collect::<Vec<_>>(),
        vec!["side.txt"]
    );
    let p1 = fetch_commit_details(
        &handle,
        &mut rx,
        RequestSlotId::LogCommitDetails,
        DetailsKey::commits(vec![merge], 1),
    )
    .await;
    assert!(p1.changes.iter().any(|c| c.path == "src/core/lib.rs"));

    let range = fetch_commit_details(
        &handle,
        &mut rx,
        RequestSlotId::LogCommitDetails,
        DetailsKey::commits(vec![change, rev(dir, "HEAD~2")], 0),
    )
    .await;
    assert!(range.changes.iter().any(|c| c.path == "src/core/lib.rs"));
    assert!(range.changes.iter().any(|c| c.path == "new.txt"));

    let side = rev(dir, "side");
    let init = rev(dir, "HEAD~2");
    let cross = fetch_commit_details(
        &handle,
        &mut rx,
        RequestSlotId::LogCommitDetails,
        DetailsKey::commits(vec![side, init], 0),
    )
    .await;
    let cross_paths: Vec<_> = cross.changes.iter().map(|c| c.path.as_str()).collect();
    assert!(cross_paths.contains(&"side.txt"), "{cross_paths:?}");
    assert!(cross_paths.contains(&"src/core/lib.rs"), "{cross_paths:?}");
    assert!(
        !cross_paths.contains(&"new.txt"),
        "interleaved main commit must not leak: {cross_paths:?}"
    );

    let diff = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(change),
            path: "src/core/lib.rs".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    assert!(!diff.is_binary);
    let lines = &diff.hunks[0].lines;
    let del = lines
        .iter()
        .find(|l| l.kind == DiffLineKind::Deleted)
        .unwrap();
    let add = lines
        .iter()
        .find(|l| l.kind == DiffLineKind::Added)
        .unwrap();
    assert_eq!(&del.text[del.word_ranges[0].0..del.word_ranges[0].1], "1");
    assert_eq!(&add.text[add.word_ranges[0].0..add.word_ranges[0].1], "2");

    let snap = fetch_snapshot(&handle, &mut rx).await;
    let pe = handle.request_path_matches(vec!["src/core".to_string()], snap);
    let matches = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::PathMatchesLoaded { matches, epoch, .. } if epoch == pe => Some(matches),
        _ => None,
    })
    .await;
    let mut got: Vec<_> = matches.iter().copied().collect();
    got.sort();
    let mut want = vec![change, rev(dir, "HEAD~2")];
    want.sort();
    assert_eq!(got, want);
}

#[tokio::test]
async fn partial_hunk_and_line_staging_matches_native_git_diff() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);

    let initial = "\
1: keep
2: hunk1_old
3: keep
4: keep
5: keep
6: keep
7: keep
8: hunk2_old_a
9: hunk2_old_b
10: keep
11: keep
12: keep
13: keep
14: keep
15: hunk3_old
16: keep
";
    fs::write(dir.join("multi.txt"), initial).unwrap();
    git(dir, &["add", "multi.txt"]);
    git(dir, &["commit", "-m", "base"]);

    let modified = "\
1: keep
2: hunk1_new
3: keep
4: keep
5: keep
6: keep
7: keep
8: hunk2_new_a
9: hunk2_new_b
10: hunk2_new_c
11: keep
12: keep
13: keep
14: keep
15: keep
16: hunk3_new
17: keep
";
    fs::write(dir.join("multi.txt"), modified).unwrap();

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let diff = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "multi.txt".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;
    assert_eq!(diff.tracker.unstaged_blocks.len(), 3);

    let b1 = diff.tracker.unstaged_blocks[1];
    let new_staged = diff.tracker.stage_lines(&LineSelection::from_iters(
        false,
        [b1.start1],
        [b1.start2, b1.start2 + 2],
    ));
    let _ = handle.dispatch(TaskRequest::ApplyStageBuffer {
        path: "multi.txt".into(),
        new_staged_bytes: new_staged,
        file_mode: 0o100644,
        remove_from_index: false,
    });
    recv_matching(&mut rx, |ev| match ev {
        EngineEvent::ExternalFsChanged(_) => Some(()),
        _ => None,
    })
    .await;

    assert_eq!(fs::read_to_string(dir.join("multi.txt")).unwrap(), modified);

    let cached_out = Command::new("git")
        .args(["diff", "--cached"])
        .current_dir(dir)
        .output()
        .unwrap();
    let cached_str = String::from_utf8_lossy(&cached_out.stdout);
    assert!(cached_str.contains("-8: hunk2_old_a"), "{cached_str}");
    assert!(cached_str.contains("+8: hunk2_new_a"), "{cached_str}");
    assert!(cached_str.contains("+10: hunk2_new_c"), "{cached_str}");
    assert!(!cached_str.contains("hunk1_new"), "{cached_str}");
    assert!(!cached_str.contains("hunk3_new"), "{cached_str}");

    let wt_out = Command::new("git")
        .args(["diff"])
        .current_dir(dir)
        .output()
        .unwrap();
    let wt_str = String::from_utf8_lossy(&wt_out.stdout);
    assert!(wt_str.contains("+2: hunk1_new"), "{wt_str}");
    assert!(wt_str.contains("+9: hunk2_new_b"), "{wt_str}");
    assert!(wt_str.contains("+16: hunk3_new"), "{wt_str}");
}

#[tokio::test]
async fn partial_stage_untracked_file_and_preserve_executable_mode() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("init.txt"), "0\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "init"]);

    let script = (1..=10).map(|i| format!("line {i}\n")).collect::<String>();
    fs::write(dir.join("run.sh"), &script).unwrap();

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let diff = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "run.sh".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;

    let staged_buf = diff
        .tracker
        .stage_lines(&LineSelection::from_iters(false, [], 0..5));
    let _ = handle.dispatch(TaskRequest::ApplyStageBuffer {
        path: "run.sh".into(),
        new_staged_bytes: staged_buf,
        file_mode: 0o100755,
        remove_from_index: false,
    });
    recv_matching(&mut rx, |ev| match ev {
        EngineEvent::ExternalFsChanged(_) => Some(()),
        _ => None,
    })
    .await;

    assert_eq!(fs::read_to_string(dir.join("run.sh")).unwrap(), script);
    let ls_out = Command::new("git")
        .args(["ls-files", "--stage", "run.sh"])
        .current_dir(dir)
        .output()
        .unwrap();
    let ls_str = String::from_utf8_lossy(&ls_out.stdout);
    assert!(
        ls_str.starts_with("100755 "),
        "expected 100755 mode: {ls_str}"
    );
}

#[tokio::test]
async fn commit_unborn_amend_undo_and_hooks_workflow() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);

    fs::write(dir.join("a.txt"), "hello\n").unwrap();
    git(dir, &["add", "a.txt"]);

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let res1 = exec_commit(
        &handle,
        &mut rx,
        1,
        CommitRequest {
            message: "feat: initial commit".into(),
            amend: false,
            signoff: true,
            run_hooks: true,
            allow_empty: false,
            author_override: None,
            stage_all_tracked: false,
            and_push: false,
            ..Default::default()
        },
    )
    .await;
    assert!(res1.success);

    fs::write(dir.join("a.txt"), "hello world\n").unwrap();
    git(dir, &["add", "a.txt"]);
    let preview = fetch_amend_preview(&handle, &mut rx).await.unwrap();
    assert!(
        preview
            .message
            .contains("Signed-off-by: Tester <tester@example.com>")
    );

    let res2 = exec_commit(
        &handle,
        &mut rx,
        2,
        CommitRequest {
            message: "feat: amended commit".into(),
            amend: true,
            signoff: true,
            run_hooks: true,
            allow_empty: false,
            author_override: None,
            stage_all_tracked: false,
            and_push: false,
            ..Default::default()
        },
    )
    .await;
    assert!(res2.success);
    assert!(res2.commit_oid.is_some());

    fs::write(dir.join("b.txt"), "b\n").unwrap();
    git(dir, &["add", "b.txt"]);
    let res3 = exec_commit(
        &handle,
        &mut rx,
        3,
        CommitRequest {
            message: "feat: second".into(),
            amend: false,
            signoff: false,
            run_hooks: true,
            allow_empty: false,
            author_override: None,
            stage_all_tracked: false,
            and_push: false,
            ..Default::default()
        },
    )
    .await;
    assert!(res3.success);

    let _ = handle.dispatch(TaskRequest::UndoLastCommit);
    let undone_msg = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::UndoCommitCompleted { restored_message } => Some(restored_message),
        _ => None,
    })
    .await;
    assert_eq!(undone_msg, "feat: second");

    if handle.git_info().is_some() {
        let hooks_dir = dir.join(".git/hooks");
        fs::create_dir_all(&hooks_dir).unwrap();
        let hook_path = hooks_dir.join("pre-commit");
        fs::write(
            &hook_path,
            "#!/bin/sh\necho 'lint failed: bad code' >&2\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&hook_path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&hook_path, perms).unwrap();
        }

        let o1 = exec_commit(
            &handle,
            &mut rx,
            4,
            CommitRequest {
                message: "feat: blocked by hook".into(),
                amend: false,
                signoff: false,
                run_hooks: true,
                allow_empty: false,
                author_override: None,
                stage_all_tracked: false,
                and_push: false,
                ..Default::default()
            },
        )
        .await;
        assert!(!o1.success, "expected pre-commit hook to fail");
        assert_eq!(
            o1.preserved_message.as_deref(),
            Some("feat: blocked by hook")
        );
        assert!(
            o1.error_output
                .as_deref()
                .unwrap_or("")
                .contains("lint failed"),
            "{:?}",
            o1.error_output
        );

        let o2 = exec_commit(
            &handle,
            &mut rx,
            5,
            CommitRequest {
                message: "feat: bypass hook".into(),
                amend: false,
                signoff: false,
                run_hooks: false,
                allow_empty: false,
                author_override: None,
                stage_all_tracked: false,
                and_push: false,
                ..Default::default()
            },
        )
        .await;
        assert!(
            o2.success,
            "expected --no-verify commit to succeed: {:?}",
            o2.error_output
        );
    }
}

#[tokio::test]
async fn amend_commit_side_loads_head_parent_diff_even_when_clean() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);

    fs::write(dir.join("note.txt"), "before line\n").unwrap();
    git(dir, &["add", "note.txt"]);
    git(dir, &["commit", "-m", "first"]);

    fs::write(dir.join("note.txt"), "after line\n").unwrap();
    git(dir, &["add", "note.txt"]);
    git(dir, &["commit", "-m", "second"]);

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    let diff = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "note.txt".into(),
            old_path: None,
            side: StageDiffSide::AmendCommit,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;

    assert_eq!(diff.hunks.len(), 1);
    let lines = &diff.hunks[0].hunk.lines;
    assert!(
        lines
            .iter()
            .any(|l| l.kind == DiffLineKind::Deleted && l.text == "before line")
    );
    assert!(
        lines
            .iter()
            .any(|l| l.kind == DiffLineKind::Added && l.text == "after line")
    );
}

#[tokio::test]
async fn file_history_follow_renames_cjk_diffs_and_supervisor_epoch_cancellation() {
    let empty_tmp = TempDir::new().unwrap();
    git(empty_tmp.path(), &["init", "-b", "main"]);
    let empty_loc = RepoLocation::discover(empty_tmp.path()).unwrap();
    let (empty_handle, mut empty_rx) = EngineSupervisor::start(empty_loc, false).unwrap();
    let empty_hist = fetch_file_history(
        &empty_handle,
        &mut empty_rx,
        FileHistoryKey::new("missing.txt", None, true, None),
    )
    .await;
    assert!(empty_hist.entries.is_empty());
    assert!(!empty_hist.truncated);

    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    git(dir, &["config", "core.autocrlf", "false"]);

    let base_lines = "line 1\nline 2\nline 3\nline 4\nline 5\nline 6\nline 7\n";
    fs::write(dir.join("a.txt"), base_lines).unwrap();
    git(dir, &["add", "a.txt"]);
    git(dir, &["commit", "-m", "c1: add a.txt"]);

    fs::write(dir.join("a.txt"), format!("{base_lines}line 8\n")).unwrap();
    git(dir, &["add", "a.txt"]);
    git(dir, &["commit", "-m", "c2: edit a.txt"]);

    fs::create_dir_all(dir.join("sub")).unwrap();
    git(dir, &["mv", "a.txt", "sub/b 中文.txt"]);
    git(dir, &["commit", "-m", "c3: rename to sub/b 中文.txt"]);

    fs::write(
        dir.join("sub/b 中文.txt"),
        format!("{base_lines}line 8\nline 9\n"),
    )
    .unwrap();
    git(dir, &["add", "sub/b 中文.txt"]);
    git(dir, &["commit", "-m", "c4: edit sub/b 中文.txt"]);

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let follow = fetch_file_history(
        &handle,
        &mut rx,
        FileHistoryKey::new("sub/b 中文.txt", None, true, None),
    )
    .await;
    assert!(!follow.truncated);
    assert_eq!(follow.entries.len(), 4);
    assert_eq!(follow.entries[0].summary, "c4: edit sub/b 中文.txt");
    assert_eq!(follow.entries[1].kind, FileStatusKind::Renamed);
    assert_eq!(follow.entries[1].old_path.as_deref(), Some("a.txt"));

    for entry in &follow.entries {
        let diff = fetch_file_diff(
            &handle,
            &mut rx,
            RequestSlotId::FileHistoryDiff,
            FileDiffKey {
                details: DetailsKey::single(entry.oid),
                path: entry.path_at_commit.clone(),
                old_path: entry.old_path.clone(),
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            None,
        )
        .await;
        if entry.kind != FileStatusKind::Renamed {
            assert!(!diff.hunks.is_empty());
        }
    }

    let cmp_versions = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::FileHistoryDiff,
        FileDiffKey {
            details: DetailsKey::compare_versions(follow.entries[3].oid, follow.entries[0].oid),
            path: follow.entries[0].path_at_commit.clone(),
            old_path: Some(follow.entries[3].path_at_commit.clone()),
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    assert!(!cmp_versions.hunks.is_empty());

    fs::write(
        dir.join("sub/b 中文.txt"),
        format!("{base_lines}line 8\nline 9\nlocal edit\n"),
    )
    .unwrap();
    let cmp_local = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::FileHistoryDiff,
        FileDiffKey {
            details: DetailsKey::compare_with_local(follow.entries[3].oid),
            path: "sub/b 中文.txt".into(),
            old_path: Some(follow.entries[3].path_at_commit.clone()),
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    assert!(!cmp_local.hunks.is_empty());

    let no_follow = fetch_file_history(
        &handle,
        &mut rx,
        FileHistoryKey::new("sub/b 中文.txt", None, false, None),
    )
    .await;
    assert_eq!(no_follow.entries.len(), 2);

    let missing = fetch_file_history(
        &handle,
        &mut rx,
        FileHistoryKey::new(
            "does/not/exist.txt",
            Some(Oid::from_bytes(follow.entries[0].oid.as_bytes().to_owned())),
            true,
            None,
        ),
    )
    .await;
    assert!(missing.entries.is_empty());

    let e1 = handle.request_file_history(FileHistoryKey::new("sub/b 中文.txt", None, true, None));
    let e2 = handle.request_file_history(FileHistoryKey::new("sub/b 中文.txt", None, false, None));
    assert!(e2 > e1);

    let latest = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::ConsoleStarted(_) => {
            panic!("read-only file history must not emit ConsoleStarted");
        }
        EngineEvent::FileHistoryLoaded { bundle, epoch } if epoch == e2 => Some(bundle),
        _ => None,
    })
    .await;
    assert_eq!(latest.entries.len(), 2);
}

#[tokio::test]
async fn large_file_exceeding_limit_short_circuits_file_and_stage_diff() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);

    let huge = vec![b'a'; MAX_DIFF_FILE_BYTES + 1024];
    fs::write(dir.join("huge.txt"), &huge).unwrap();
    git(dir, &["add", "huge.txt"]);
    git(dir, &["commit", "-m", "add huge file"]);
    let head = rev(dir, "HEAD");

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let file_diff = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(head),
            path: "huge.txt".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    assert!(file_diff.is_too_large);
    assert!(file_diff.hunks.is_empty());

    let mut huge_wt = huge;
    huge_wt.extend_from_slice(b"\nmore\n");
    fs::write(dir.join("huge.txt"), &huge_wt).unwrap();

    let stage_diff = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "huge.txt".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;
    assert!(stage_diff.is_too_large);
    assert!(stage_diff.hunks.is_empty());
    assert!(stage_diff.vcs_bytes.is_empty());
    assert!(stage_diff.local_bytes.is_empty());
}

#[tokio::test]
async fn fast_file_diff_paths_match_rename_add_delete_compare_local_and_multi_commit_oids() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);

    fs::write(dir.join("keep.txt"), "one\ntwo\n").unwrap();
    fs::write(dir.join("to_delete.txt"), "bye1\nbye2\n").unwrap();
    fs::write(dir.join("old_name.txt"), "rename line 1\nrename line 2\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "c1"]);
    let c1 = rev(dir, "HEAD");

    fs::write(dir.join("keep.txt"), "one\ntwo_v2\n").unwrap();
    fs::write(dir.join("added.txt"), "new_a\nnew_b\n").unwrap();
    fs::remove_file(dir.join("to_delete.txt")).unwrap();
    git(dir, &["mv", "old_name.txt", "new_name.txt"]);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-m", "c2"]);
    let c2 = rev(dir, "HEAD");

    fs::write(dir.join("keep.txt"), "one\ntwo_v3\nthree\n").unwrap();
    git(dir, &["add", "keep.txt"]);
    git(dir, &["commit", "-m", "c3"]);
    let c3 = rev(dir, "HEAD");

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let bundle_c2 = fetch_commit_details(
        &handle,
        &mut rx,
        RequestSlotId::LogCommitDetails,
        DetailsKey::single(c2),
    )
    .await;
    let ren = bundle_c2
        .changes
        .iter()
        .find(|c| c.path == "new_name.txt")
        .unwrap();
    assert_eq!(ren.kind, FileStatusKind::Renamed);
    assert_eq!(ren.old_path.as_deref(), Some("old_name.txt"));
    assert!(ren.old_oid.is_some() && ren.new_oid.is_some());

    let diff_add = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(c2),
            path: "added.txt".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    assert!(
        diff_add.hunks[0]
            .lines
            .iter()
            .all(|l| l.kind == DiffLineKind::Added)
    );

    let diff_del = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(c2),
            path: "to_delete.txt".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    assert!(
        diff_del.hunks[0]
            .lines
            .iter()
            .all(|l| l.kind == DiffLineKind::Deleted)
    );

    let diff_ren = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(c2),
            path: "new_name.txt".into(),
            old_path: Some("old_name.txt".into()),
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    assert!(
        diff_ren.hunks.is_empty(),
        "identical rename has empty hunks"
    );

    let multi_key = DetailsKey::commits(vec![c3, c2], 0);
    let multi_bundle = fetch_commit_details(
        &handle,
        &mut rx,
        RequestSlotId::LogCommitDetails,
        multi_key.clone(),
    )
    .await;
    let keep_change = multi_bundle
        .changes
        .iter()
        .find(|c| c.path == "keep.txt")
        .unwrap();
    let fkey = FileDiffKey {
        details: multi_key,
        path: "keep.txt".into(),
        old_path: None,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    };
    let via_oids = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        fkey.clone(),
        Some((keep_change.old_oid, keep_change.new_oid)),
    )
    .await;
    let via_fallback =
        fetch_file_diff(&handle, &mut rx, RequestSlotId::LogFileDiff, fkey, None).await;
    assert_eq!(via_oids, via_fallback);

    fs::write(dir.join("keep.txt"), "one\ntwo_local\n").unwrap();
    let cmp_local = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::compare_with_local(c1),
            path: "keep.txt".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    assert!(
        cmp_local.hunks[0]
            .lines
            .iter()
            .any(|l| l.kind == DiffLineKind::Added && l.text == "two_local")
    );

    let cmp_ver = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::compare_versions(c1, c3),
            path: "keep.txt".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    assert!(
        cmp_ver.hunks[0]
            .lines
            .iter()
            .any(|l| l.kind == DiffLineKind::Added && l.text == "three")
    );
}

#[tokio::test]
async fn stage_diff_index_entry_conflict_vs_normal_detection() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("conflict.txt"), "base\n").unwrap();
    fs::write(dir.join("clean.txt"), "ok\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "base"]);

    git(dir, &["checkout", "-b", "branch_a"]);
    fs::write(dir.join("conflict.txt"), "ours\n").unwrap();
    git(dir, &["add", "conflict.txt"]);
    git(dir, &["commit", "-m", "ours"]);

    git(dir, &["checkout", "main"]);
    fs::write(dir.join("conflict.txt"), "theirs\n").unwrap();
    fs::write(dir.join("clean.txt"), "ok_edited\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "theirs"]);

    let merge_out = git_output(dir, &["merge", "branch_a"]);
    assert!(
        !merge_out.status.success()
            && String::from_utf8_lossy(&merge_out.stdout).contains("CONFLICT"),
        "expected merge conflict, got status={:?}, stdout={}, stderr={}",
        merge_out.status,
        String::from_utf8_lossy(&merge_out.stdout),
        String::from_utf8_lossy(&merge_out.stderr),
    );

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let conflicted = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "conflict.txt".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;
    assert!(conflicted.is_conflicted);
    assert!(!conflicted.hunks.is_empty());

    let normal = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "clean.txt".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;
    assert!(!normal.is_conflicted);
}

#[tokio::test]
async fn real_tab_indented_files_preserve_raw_tabs_in_diffs_and_partial_staging() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "core.autocrlf", "false"]);

    let v1 = "fn main() {\n\tlet x = 1;\n\tlet y = 2;\n}\n";
    fs::write(dir.join("tabs.rs"), v1).unwrap();
    git(dir, &["add", "tabs.rs"]);
    git(dir, &["commit", "-m", "v1"]);

    let v2 = "fn main() {\n\tlet x = 10;\n\tlet y = 2;\n}\n";
    fs::write(dir.join("tabs.rs"), v2).unwrap();
    git(dir, &["add", "tabs.rs"]);
    git(dir, &["commit", "-m", "v2"]);
    let c2 = rev(dir, "HEAD");

    let v3 = "fn main() {\n\tlet x = 10;\n\tlet y = 20;\n\tlet z = 30;\n}\n";
    fs::write(dir.join("tabs.rs"), v3).unwrap();

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    // 1. Two-doc FileDiff preserves raw '\t' and accurate word_ranges byte offsets.
    let file_diff = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(c2),
            path: "tabs.rs".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    let added = file_diff.hunks[0]
        .lines
        .iter()
        .find(|l| l.kind == DiffLineKind::Added)
        .expect("added line");
    assert!(
        added.text.starts_with('\t'),
        "FileDiff must preserve raw tab: {:?}",
        added.text
    );
    assert_eq!(added.text, "\tlet x = 10;");
    assert_eq!(
        &added.text[added.word_ranges[0].0..added.word_ranges[0].1],
        "10"
    );

    // 2. Three-doc StageDiff preserves raw '\t' and partial staging keeps verbatim '\t' bytes.
    let stage_diff = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "tabs.rs".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;
    let stage_added = stage_diff.hunks[0]
        .hunk
        .lines
        .iter()
        .find(|l| l.kind == DiffLineKind::Added)
        .expect("stage added line");
    assert!(
        stage_added.text.starts_with('\t'),
        "StageDiff must preserve raw tab: {:?}",
        stage_added.text
    );

    let b = stage_diff.tracker.unstaged_blocks[0];
    let new_staged =
        stage_diff
            .tracker
            .stage_lines(&LineSelection::from_iters(false, [b.start1], [b.start2]));
    assert!(
        new_staged.windows(5).any(|w| w == b"\tlet "),
        "partial stage buffer must retain raw tab bytes"
    );
    let _ = handle.dispatch(TaskRequest::ApplyStageBuffer {
        path: "tabs.rs".into(),
        new_staged_bytes: new_staged.clone(),
        file_mode: 0o100644,
        remove_from_index: false,
    });
    recv_matching(&mut rx, |ev| match ev {
        EngineEvent::ExternalFsChanged(_) => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(fs::read_to_string(dir.join("tabs.rs")).unwrap(), v3);
    let staged_blob = Command::new("git")
        .args(["show", ":tabs.rs"])
        .current_dir(dir)
        .output()
        .unwrap();
    assert_eq!(staged_blob.stdout, new_staged);
}

#[tokio::test]
async fn blame_tracks_commits_moves_uncommitted_lines_and_guards() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    git(dir, &["config", "core.autocrlf", "false"]);

    // c1: 3 lines
    fs::write(dir.join("code.rs"), "line1_v1\nline2_v1\nline3_v1\n").unwrap();
    git(dir, &["add", "code.rs"]);
    git(dir, &["commit", "-m", "c1: initial"]);
    let c1 = rev(dir, "HEAD");

    // c2: modify line 2
    fs::write(dir.join("code.rs"), "line1_v1\nline2_v2\nline3_v1\n").unwrap();
    git(dir, &["add", "code.rs"]);
    git(dir, &["commit", "-m", "c2: edit line 2"]);
    let c2 = rev(dir, "HEAD");

    // c3: modify line 3
    fs::write(dir.join("code.rs"), "line1_v1\nline2_v2\nline3_v3\n").unwrap();
    git(dir, &["add", "code.rs"]);
    git(dir, &["commit", "-m", "c3: edit line 3"]);
    let c3 = rev(dir, "HEAD");

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    // Check commit c3 blame
    let b3 = fetch_blame(
        &handle,
        &mut rx,
        BlameKey {
            path: "code.rs".into(),
            rev: Some(c3),
            options: BlameOptions::default(),
        },
    )
    .await
    .expect("blame c3");
    assert!(!b3.uncommitted_oid_present);
    assert_eq!(b3.lines.len(), 3);
    assert_eq!(b3.lines[0].oid, c1);
    assert_eq!(b3.lines[1].oid, c2);
    assert_eq!(b3.lines[2].oid, c3);
    assert_eq!(b3.content_lines(), vec!["line1_v1", "line2_v2", "line3_v3"]);
    assert!(b3.commits[&c1].is_boundary);
    assert_eq!(b3.commits[&c3].previous, Some((c2, "code.rs".into())));

    // c4: git mv + move lines around to verify -M -C still traces back to c1/c2/c3
    git(dir, &["mv", "code.rs", "moved.rs"]);
    git(dir, &["commit", "-m", "c4: rename code.rs"]);
    let c4 = rev(dir, "HEAD");
    fs::write(
        dir.join("moved.rs"),
        "line1_v1\nline2_v2\nline3_v3\nuncommitted\n",
    )
    .unwrap();

    let moved_blame = fetch_blame(
        &handle,
        &mut rx,
        BlameKey {
            path: "moved.rs".into(),
            rev: None,
            options: BlameOptions {
                ignore_whitespace: false,
                move_detection: jbgit_core::MoveDetection::AcrossFiles,
                prefer_commit_date: false,
            },
        },
    )
    .await
    .expect("blame moved worktree");
    assert!(moved_blame.uncommitted_oid_present);
    assert_eq!(moved_blame.lines.len(), 4);
    assert_eq!(moved_blame.lines[0].oid, c1);
    assert_eq!(moved_blame.lines[0].orig_path, "code.rs");
    assert_eq!(moved_blame.lines[1].oid, c2);
    assert_eq!(moved_blame.lines[2].oid, c3);
    assert_eq!(moved_blame.lines[3].oid, Oid::ZERO);
    assert_eq!(
        moved_blame.commits[&Oid::ZERO].author.name,
        "Not Committed Yet"
    );

    // Also confirm `c4` exists and blaming at `c4` works
    let c4_blame = fetch_blame(
        &handle,
        &mut rx,
        BlameKey {
            path: "moved.rs".into(),
            rev: Some(c4),
            options: BlameOptions::default(),
        },
    )
    .await
    .expect("blame c4");
    assert_eq!(c4_blame.lines.len(), 3);

    // Binary and > 4 MiB files must return structured BlameFailureKind.
    fs::write(dir.join("bin.dat"), b"\x00\x01\x02hello").unwrap();
    git(dir, &["add", "bin.dat"]);
    git(dir, &["commit", "-m", "add binary"]);
    let (kind, _) = fetch_blame(
        &handle,
        &mut rx,
        BlameKey {
            path: "bin.dat".into(),
            rev: None,
            options: BlameOptions::default(),
        },
    )
    .await
    .expect_err("binary must fail");
    assert_eq!(kind, BlameFailureKind::Binary);

    let huge = vec![b'x'; MAX_DIFF_FILE_BYTES + 1024];
    fs::write(dir.join("huge.txt"), &huge).unwrap();
    let (kind, _) = fetch_blame(
        &handle,
        &mut rx,
        BlameKey {
            path: "huge.txt".into(),
            rev: None,
            options: BlameOptions::default(),
        },
    )
    .await
    .expect_err("huge worktree file must fail");
    assert_eq!(
        kind,
        BlameFailureKind::TooLarge {
            limit: MAX_DIFF_FILE_BYTES
        }
    );
}

#[tokio::test]
async fn selection_history_traces_line_range_and_crosses_renames() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    git(dir, &["config", "core.autocrlf", "false"]);

    // Commit 1: file with top_fn (lines 1..=3) and bottom_fn (lines 5..=7)
    fs::write(
        dir.join("funcs.rs"),
        "fn top_fn() {\n    let x = 1;\n}\n\nfn bottom_fn() {\n    let y = 1;\n}\n",
    )
    .unwrap();
    git(dir, &["add", "funcs.rs"]);
    git(dir, &["commit", "-m", "c1: add top_fn and bottom_fn"]);

    // Commit 2: edit bottom_fn only
    fs::write(
        dir.join("funcs.rs"),
        "fn top_fn() {\n    let x = 1;\n}\n\nfn bottom_fn() {\n    let y = 2;\n}\n",
    )
    .unwrap();
    git(dir, &["add", "funcs.rs"]);
    git(dir, &["commit", "-m", "c2: edit bottom_fn only"]);

    // Commit 3: edit top_fn
    fs::write(
        dir.join("funcs.rs"),
        "fn top_fn() {\n    let x = 2;\n}\n\nfn bottom_fn() {\n    let y = 2;\n}\n",
    )
    .unwrap();
    git(dir, &["add", "funcs.rs"]);
    git(dir, &["commit", "-m", "c3: edit top_fn"]);

    // Commit 4: edit bottom_fn only again
    fs::write(
        dir.join("funcs.rs"),
        "fn top_fn() {\n    let x = 2;\n}\n\nfn bottom_fn() {\n    let y = 3;\n}\n",
    )
    .unwrap();
    git(dir, &["add", "funcs.rs"]);
    git(dir, &["commit", "-m", "c4: edit bottom_fn again"]);

    // Commit 5: git mv + edit top_fn
    git(dir, &["mv", "funcs.rs", "renamed_funcs.rs"]);
    fs::write(
        dir.join("renamed_funcs.rs"),
        "fn top_fn() {\n    let x = 3;\n}\n\nfn bottom_fn() {\n    let y = 3;\n}\n",
    )
    .unwrap();
    git(dir, &["add", "renamed_funcs.rs"]);
    git(dir, &["commit", "-m", "c5: rename and edit top_fn"]);

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let sel = fetch_file_history(
        &handle,
        &mut rx,
        FileHistoryKey::new("renamed_funcs.rs", None, false, Some((1, 3))),
    )
    .await;

    assert!(!sel.truncated);
    // Only c5, c3, c1 touched top_fn (lines 1..=3); c4 and c2 touched bottom_fn only!
    let summaries: Vec<&str> = sel.entries.iter().map(|e| e.summary.as_str()).collect();
    assert_eq!(
        summaries,
        vec![
            "c5: rename and edit top_fn",
            "c3: edit top_fn",
            "c1: add top_fn and bottom_fn"
        ]
    );
    assert!(sel.entries.iter().all(|e| e.range_patch.is_some()));
    assert_eq!(sel.entries[0].old_path.as_deref(), Some("funcs.rs"));
    assert_eq!(sel.entries[0].path_at_commit, "renamed_funcs.rs");
    assert_eq!(sel.entries[2].path_at_commit, "funcs.rs");
}

async fn run_git_op(
    handle: &jbgit_engine::EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    op: jbgit_core::GitOp,
) -> jbgit_core::GitOpOutcome {
    let _ = handle.dispatch(jbgit_engine::TaskRequest::RunGitOp { op });
    recv_matching(rx, |ev| match ev {
        EngineEvent::GitOpFinished(outcome) => Some(outcome),
        _ => None,
    })
    .await
}

async fn check_remote_tag(
    handle: &jbgit_engine::EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    remote: &str,
    tag: &str,
) -> Option<bool> {
    let epoch = handle
        .dispatch(jbgit_engine::TaskRequest::CheckRemoteTag {
            remote: remote.to_string(),
            tag: tag.to_string(),
        })
        .expect("CheckRemoteTag epoch");
    let expected_remote = remote.to_string();
    let expected_tag = tag.to_string();
    recv_matching(rx, |ev| match ev {
        EngineEvent::ConsoleStarted(_) => {
            panic!("read-only CheckRemoteTag must not emit ConsoleStarted");
        }
        EngineEvent::RemoteTagChecked {
            remote,
            tag,
            exists,
            epoch: e,
        } if e == epoch && remote == expected_remote && tag == expected_tag => Some(exists),
        _ => None,
    })
    .await
}

async fn load_outgoing(
    handle: &jbgit_engine::EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    key: jbgit_core::OutgoingKey,
) -> Arc<jbgit_core::OutgoingBundle> {
    let epoch = handle
        .dispatch(jbgit_engine::TaskRequest::LoadOutgoing { key: key.clone() })
        .expect("LoadOutgoing epoch");
    recv_matching(rx, |ev| match ev {
        EngineEvent::ConsoleStarted(_) => {
            panic!("read-only LoadOutgoing must not emit ConsoleStarted");
        }
        EngineEvent::OutgoingLoaded { bundle, epoch: e } if e == epoch && bundle.key == key => {
            Some(bundle)
        }
        _ => None,
    })
    .await
}

#[tokio::test]
async fn snapshot_lists_remotes_with_fetch_and_push_urls() {
    let dir_guard = TempDir::new().unwrap();
    let dir = dir_guard.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("a.txt"), "a\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "init"]);

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    let snap = fetch_snapshot(&handle, &mut rx).await;
    assert!(snap.remotes.is_empty());
    assert_eq!(snap.default_remote(), None);

    git(
        dir,
        &[
            "remote",
            "add",
            "zeta",
            "https://u:secret@example.com/z.git",
        ],
    );
    git(
        dir,
        &["remote", "add", "origin", "https://example.com/o.git"],
    );
    git(
        dir,
        &[
            "config",
            "remote.pushonly.pushurl",
            "ssh://git@example.com/p.git",
        ],
    );
    let snap = fetch_snapshot(&handle, &mut rx).await;
    let names: Vec<&str> = snap.remote_names().collect();
    assert_eq!(names, vec!["origin", "pushonly", "zeta"]);
    assert_eq!(snap.default_remote().as_deref(), Some("origin"));

    let zeta = snap.remote("zeta").unwrap();
    assert_eq!(
        zeta.fetch_url.as_deref(),
        Some("https://u:secret@example.com/z.git")
    );
    assert_eq!(zeta.push_url, None);
    assert_eq!(zeta.display_fetch_url(), "https://u:***@example.com/z.git");
    assert!(!format!("{snap:?}").contains("secret"));

    let push_only = snap.remote("pushonly").unwrap();
    assert_eq!(push_only.fetch_url, None);
    assert_eq!(
        push_only.push_url.as_deref(),
        Some("ssh://git@example.com/p.git")
    );
    assert_eq!(
        push_only.effective_push_url(),
        Some("ssh://git@example.com/p.git")
    );
}

#[tokio::test]
async fn remote_lifecycle_add_fetch_rename_set_url_and_remove() {
    use jbgit_core::{GitFailure, GitOp};

    let upstream_guard = TempDir::new().unwrap();
    let upstream = upstream_guard.path();
    git(upstream, &["init", "-b", "main"]);
    fs::write(upstream.join("u.txt"), "u\n").unwrap();
    git(upstream, &["add", "."]);
    git(upstream, &["commit", "-m", "upstream"]);
    git(upstream, &["branch", "feature"]);

    let local_guard = TempDir::new().unwrap();
    let dir = local_guard.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("l.txt"), "l\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "local"]);

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    let url = upstream.to_str().unwrap().to_string();

    let added = run_git_op(
        &handle,
        &mut rx,
        GitOp::AddRemote {
            name: "fork".into(),
            url: url.clone(),
        },
    )
    .await;
    assert!(added.success, "{added:?}");

    let dup = run_git_op(
        &handle,
        &mut rx,
        GitOp::AddRemote {
            name: "fork".into(),
            url: url.clone(),
        },
    )
    .await;
    assert!(!dup.success);
    assert_eq!(dup.failure, Some(GitFailure::RemoteAlreadyExists));

    let fetched = run_git_op(
        &handle,
        &mut rx,
        GitOp::FetchRemote {
            name: "fork".into(),
        },
    )
    .await;
    assert!(fetched.success, "{fetched:?}");
    let snap = fetch_snapshot(&handle, &mut rx).await;
    let tracking: Vec<&str> = snap
        .tracking_refs_of("fork")
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(tracking, vec!["fork/feature", "fork/main"]);

    let renamed = run_git_op(
        &handle,
        &mut rx,
        GitOp::RenameRemote {
            old: "fork".into(),
            new: "mine".into(),
        },
    )
    .await;
    assert!(renamed.success, "{renamed:?}");
    let snap = fetch_snapshot(&handle, &mut rx).await;
    assert!(snap.remote("fork").is_none());
    assert_eq!(
        snap.remote("mine").unwrap().fetch_url.as_deref(),
        Some(url.as_str())
    );
    let tracking: Vec<&str> = snap
        .tracking_refs_of("mine")
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(tracking, vec!["mine/feature", "mine/main"]);
    assert!(snap.tracking_refs_of("fork").is_empty());

    let push_url = "https://u:pw@example.com/mine.git";
    let set = run_git_op(
        &handle,
        &mut rx,
        GitOp::SetRemoteUrl {
            name: "mine".into(),
            url: push_url.into(),
            push: true,
        },
    )
    .await;
    assert!(set.success, "{set:?}");
    let snap = fetch_snapshot(&handle, &mut rx).await;
    let mine = snap.remote("mine").unwrap();
    assert_eq!(mine.push_url.as_deref(), Some(push_url));
    assert_eq!(mine.fetch_url.as_deref(), Some(url.as_str()));

    let removed = run_git_op(
        &handle,
        &mut rx,
        GitOp::RemoveRemote {
            name: "mine".into(),
        },
    )
    .await;
    assert!(removed.success, "{removed:?}");
    let snap = fetch_snapshot(&handle, &mut rx).await;
    assert!(snap.remotes.is_empty());
    assert!(!snap.refs.iter().any(|r| r.kind == RefKind::RemoteBranch));
}

#[tokio::test]
async fn tag_management_lifecycle_push_remote_check_overwrite_delete_and_restore() {
    use jbgit_core::{GitFailure, GitOp};

    let bare_dir = TempDir::new().unwrap();
    git(bare_dir.path(), &["init", "--bare", "-b", "main"]);

    let local_dir = TempDir::new().unwrap();
    let dir = local_dir.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    git(
        dir,
        &["remote", "add", "origin", bare_dir.path().to_str().unwrap()],
    );

    fs::write(dir.join("file.txt"), "c1\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "c1"]);
    let c1 = rev(dir, "HEAD");

    fs::write(dir.join("file.txt"), "c2\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "c2"]);
    let c2 = rev(dir, "HEAD");
    git(dir, &["push", "-u", "origin", "main"]);

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    // Create annotated tag v1.0 on c1.
    let out = run_git_op(
        &handle,
        &mut rx,
        GitOp::CreateTag {
            name: "v1.0".into(),
            target: c1,
            message: Some("release 1.0".into()),
            force: false,
            sign: false,
        },
    )
    .await;
    assert!(out.success, "{out:?}");
    assert_eq!(rev(dir, "v1.0^{}"), c1);

    // Creating duplicate tag without force fails with TagAlreadyExists.
    let dup = run_git_op(
        &handle,
        &mut rx,
        GitOp::CreateTag {
            name: "v1.0".into(),
            target: c2,
            message: None,
            force: false,
            sign: false,
        },
    )
    .await;
    assert!(!dup.success);
    assert_eq!(dup.failure, Some(GitFailure::TagAlreadyExists));

    // Overwriting with force = true moves local tag to c2.
    let overwrite = run_git_op(
        &handle,
        &mut rx,
        GitOp::CreateTag {
            name: "v1.0".into(),
            target: c2,
            message: None,
            force: true,
            sign: false,
        },
    )
    .await;
    assert!(overwrite.success, "{overwrite:?}");
    assert_eq!(rev(dir, "v1.0^{}"), c2);

    // Remote does not have v1.0 yet.
    assert_eq!(
        check_remote_tag(&handle, &mut rx, "origin", "v1.0").await,
        Some(false)
    );

    // Push tag to origin, then remote check reports Some(true).
    let push_tag = run_git_op(
        &handle,
        &mut rx,
        GitOp::PushTag {
            remote: "origin".into(),
            name: "v1.0".into(),
            force: false,
        },
    )
    .await;
    assert!(push_tag.success, "{push_tag:?}");
    assert_eq!(
        check_remote_tag(&handle, &mut rx, "origin", "v1.0").await,
        Some(true)
    );

    // Move local v1.0 back to c1; non-forced PushTag fails with TagAlreadyExists.
    let move_back = run_git_op(
        &handle,
        &mut rx,
        GitOp::CreateTag {
            name: "v1.0".into(),
            target: c1,
            message: None,
            force: true,
            sign: false,
        },
    )
    .await;
    assert!(move_back.success, "{move_back:?}");

    let push_conflict = run_git_op(
        &handle,
        &mut rx,
        GitOp::PushTag {
            remote: "origin".into(),
            name: "v1.0".into(),
            force: false,
        },
    )
    .await;
    assert!(!push_conflict.success);
    assert_eq!(push_conflict.failure, Some(GitFailure::TagAlreadyExists));

    // Force push tag succeeds and updates remote tag target.
    let force_push_tag = run_git_op(
        &handle,
        &mut rx,
        GitOp::PushTag {
            remote: "origin".into(),
            name: "v1.0".into(),
            force: true,
        },
    )
    .await;
    assert!(force_push_tag.success, "{force_push_tag:?}");
    assert_eq!(rev(bare_dir.path(), "refs/tags/v1.0^{}"), c1);

    // Delete remote tag, verify CheckRemoteTag now returns Some(false).
    let del_remote = run_git_op(
        &handle,
        &mut rx,
        GitOp::DeleteRemoteTag {
            remote: "origin".into(),
            name: "v1.0".into(),
        },
    )
    .await;
    assert!(del_remote.success, "{del_remote:?}");
    assert_eq!(
        check_remote_tag(&handle, &mut rx, "origin", "v1.0").await,
        Some(false)
    );

    // Delete local tag, verify gone, then RestoreTag restores it at c1.
    let del_local = run_git_op(
        &handle,
        &mut rx,
        GitOp::DeleteTag {
            name: "v1.0".into(),
            tip: c1,
        },
    )
    .await;
    assert!(del_local.success, "{del_local:?}");
    let listed = git_output(dir, &["tag", "-l", "v1.0"]);
    assert!(String::from_utf8_lossy(&listed.stdout).trim().is_empty());

    let restored = run_git_op(
        &handle,
        &mut rx,
        GitOp::RestoreTag {
            name: "v1.0".into(),
            oid: c1,
        },
    )
    .await;
    assert!(restored.success, "{restored:?}");
    assert_eq!(rev(dir, "v1.0^{}"), c1);
}

#[tokio::test]
async fn outgoing_commits_and_push_rejected_sequence_retry() {
    use jbgit_core::{
        GitFailure, GitOp, OutgoingKey, PushForce, PushTagMode, parse_push_porcelain,
    };

    let bare_dir = TempDir::new().unwrap();
    git(bare_dir.path(), &["init", "--bare", "-b", "main"]);

    let work_a = TempDir::new().unwrap();
    let dir_a = work_a.path();
    git(dir_a, &["init", "-b", "main"]);
    git(dir_a, &["config", "user.name", "Tester A"]);
    git(dir_a, &["config", "user.email", "a@example.com"]);
    git(
        dir_a,
        &["remote", "add", "origin", bare_dir.path().to_str().unwrap()],
    );

    fs::write(dir_a.join("base.txt"), "base\n").unwrap();
    git(dir_a, &["add", "."]);
    git(dir_a, &["commit", "-m", "c1: base"]);
    git(dir_a, &["push", "-u", "origin", "main"]);

    // Second clone used later to advance remote main independently.
    let work_b = TempDir::new().unwrap();
    let dir_b = work_b.path();
    git(dir_b, &["clone", bare_dir.path().to_str().unwrap(), "."]);
    git(dir_b, &["config", "user.name", "Tester B"]);
    git(dir_b, &["config", "user.email", "b@example.com"]);

    let loc = RepoLocation::discover(dir_a).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    // 1. Up-to-date branch: remote_exists = true, 0 commits, 0 files.
    let up_to_date = load_outgoing(
        &handle,
        &mut rx,
        OutgoingKey {
            branch: "main".into(),
            remote: "origin".into(),
            remote_branch: "main".into(),
            up_to: None,
        },
    )
    .await;
    assert!(up_to_date.remote_exists);
    assert!(up_to_date.commits.is_empty());
    assert_eq!(up_to_date.files_changed, 0);

    // 2. Branch whose remote ref does not exist yet.
    git(dir_a, &["checkout", "-b", "feat"]);
    fs::write(dir_a.join("a.txt"), "a1\n").unwrap();
    git(dir_a, &["add", "."]);
    git(dir_a, &["commit", "-m", "f1: add a.txt"]);
    let f1 = rev(dir_a, "HEAD");

    fs::write(dir_a.join("b.txt"), "b1\n").unwrap();
    git(dir_a, &["add", "."]);
    git(dir_a, &["commit", "-m", "f2: add b.txt"]);
    let f2 = rev(dir_a, "HEAD");

    let new_branch_bundle = load_outgoing(
        &handle,
        &mut rx,
        OutgoingKey {
            branch: "feat".into(),
            remote: "origin".into(),
            remote_branch: "feat".into(),
            up_to: None,
        },
    )
    .await;
    assert!(!new_branch_bundle.remote_exists);
    assert_eq!(new_branch_bundle.commits.len(), 2);
    assert_eq!(new_branch_bundle.commits[0].oid, f2);
    assert_eq!(new_branch_bundle.commits[1].oid, f1);
    assert_eq!(new_branch_bundle.files_changed, 2);

    // Truncated with up_to: Some(f1).
    let truncated_bundle = load_outgoing(
        &handle,
        &mut rx,
        OutgoingKey {
            branch: "feat".into(),
            remote: "origin".into(),
            remote_branch: "feat".into(),
            up_to: Some(f1),
        },
    )
    .await;
    assert_eq!(truncated_bundle.commits.len(), 1);
    assert_eq!(truncated_bundle.commits[0].oid, f1);
    assert_eq!(truncated_bundle.files_changed, 1);

    // 3. Ahead on existing remote branch `main`.
    git(dir_a, &["checkout", "main"]);
    fs::write(dir_a.join("m2.txt"), "m2\n").unwrap();
    git(dir_a, &["add", "."]);
    git(dir_a, &["commit", "-m", "m2"]);
    fs::write(dir_a.join("m3.txt"), "m3\n").unwrap();
    git(dir_a, &["add", "."]);
    git(dir_a, &["commit", "-m", "m3"]);

    let ahead_bundle = load_outgoing(
        &handle,
        &mut rx,
        OutgoingKey {
            branch: "main".into(),
            remote: "origin".into(),
            remote_branch: "main".into(),
            up_to: None,
        },
    )
    .await;
    assert!(ahead_bundle.remote_exists);
    assert_eq!(ahead_bundle.commits.len(), 2);
    assert_eq!(ahead_bundle.files_changed, 2);

    // 4. Advance bare remote from work_b -> local push gets rejected -> Sequence(Fetch + Rebase + Push) succeeds.
    fs::write(dir_b.join("remote_only.txt"), "from b\n").unwrap();
    git(dir_b, &["add", "."]);
    git(dir_b, &["commit", "-m", "remote commit"]);
    git(dir_b, &["push", "origin", "main"]);

    let push_main = GitOp::Push {
        branch: "main".into(),
        remote: "origin".into(),
        remote_branch: "main".into(),
        set_upstream: false,
        force: PushForce::None,
        tags: PushTagMode::None,
        up_to: None,
        no_verify: false,
        expected_remote_oid: None,
    };
    let rejected = run_git_op(&handle, &mut rx, push_main.clone()).await;
    assert!(!rejected.success);
    assert_eq!(rejected.failure, Some(GitFailure::PushRejected));

    let recovered = run_git_op(
        &handle,
        &mut rx,
        GitOp::Sequence(vec![
            GitOp::Fetch,
            GitOp::Rebase {
                options: jbgit_core::RebaseOptions::onto("origin/main", None),
            },
            push_main,
        ]),
    )
    .await;
    assert!(recovered.success, "{recovered:?}");
    let summary = parse_push_porcelain(&recovered.stdout);
    assert!(summary.commit_range.is_some(), "{:?}", recovered.stdout);
    assert_eq!(rev(bare_dir.path(), "refs/heads/main"), rev(dir_a, "HEAD"));
    assert!(dir_a.join("remote_only.txt").exists());

    // 5. Push with Follow tags pushes reachable annotated tag and porcelain summary reports it.
    fs::write(dir_a.join("m4.txt"), "m4\n").unwrap();
    git(dir_a, &["add", "."]);
    git(dir_a, &["commit", "-m", "m4"]);
    git(dir_a, &["tag", "-a", "v2.0", "-m", "v2 release"]);

    let follow = run_git_op(
        &handle,
        &mut rx,
        GitOp::Push {
            branch: "main".into(),
            remote: "origin".into(),
            remote_branch: "main".into(),
            set_upstream: false,
            force: PushForce::None,
            tags: PushTagMode::Follow,
            up_to: None,
            no_verify: false,
            expected_remote_oid: None,
        },
    )
    .await;
    assert!(follow.success, "{follow:?}");
    let follow_summary = parse_push_porcelain(&follow.stdout);
    assert_eq!(follow_summary.pushed_tags, 1, "{:?}", follow.stdout);
    assert!(follow_summary.commit_range.is_some());
    assert_eq!(
        rev(bare_dir.path(), "refs/tags/v2.0^{}"),
        rev(dir_a, "HEAD")
    );
}

#[tokio::test]
async fn worktree_lifecycle_add_list_lock_remove_and_prune() {
    use jbgit_core::{GitFailure, GitOp, WorktreeBranch};

    let root_guard = TempDir::new().unwrap();
    let root = root_guard.path();
    let dir = root.join("main");
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-b", "main"]);
    fs::write(dir.join("a.txt"), "a\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-m", "init"]);
    git(&dir, &["branch", "feature"]);

    let loc = RepoLocation::discover(&dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    // No linked worktrees: only the synthesized main entry.
    let snap = fetch_snapshot(&handle, &mut rx).await;
    assert_eq!(snap.worktrees.len(), 1);
    let main_wt = &snap.worktrees[0];
    assert!(main_wt.is_main && !main_wt.is_bare && !main_wt.detached);
    assert_eq!(main_wt.branch.as_deref(), Some("main"));
    assert_eq!(snap.current_worktree().map(|w| w.is_main), Some(true));
    assert!(snap.worktree_of_branch("feature").is_none());

    let wt_feature = root.join("main-feature");
    let added = run_git_op(
        &handle,
        &mut rx,
        GitOp::AddWorktree {
            path: wt_feature.clone(),
            branch: WorktreeBranch::Existing("feature".into()),
            force: false,
        },
    )
    .await;
    assert!(added.success, "{added:?}");
    let wt_new = root.join("main-topic");
    let added = run_git_op(
        &handle,
        &mut rx,
        GitOp::AddWorktree {
            path: wt_new.clone(),
            branch: WorktreeBranch::New {
                name: "topic".into(),
                start: "main".into(),
            },
            force: false,
        },
    )
    .await;
    assert!(added.success, "{added:?}");
    let head = rev(&dir, "HEAD");
    let wt_detached = root.join("main-detached");
    let added = run_git_op(
        &handle,
        &mut rx,
        GitOp::AddWorktree {
            path: wt_detached.clone(),
            branch: WorktreeBranch::Detached(head),
            force: false,
        },
    )
    .await;
    assert!(added.success, "{added:?}");

    // The same branch cannot be checked out twice.
    let dup = run_git_op(
        &handle,
        &mut rx,
        GitOp::AddWorktree {
            path: root.join("main-feature-2"),
            branch: WorktreeBranch::Existing("feature".into()),
            force: false,
        },
    )
    .await;
    assert!(!dup.success);
    assert!(
        matches!(&dup.failure, Some(GitFailure::BranchCheckedOutInWorktree { branch, .. }) if branch == "feature"),
        "{dup:?}"
    );

    let snap = fetch_snapshot(&handle, &mut rx).await;
    assert_eq!(snap.worktrees.len(), 4, "{:?}", snap.worktrees);
    assert!(snap.worktrees[0].is_main);
    assert!(snap.current_worktree().is_some_and(|w| w.is_main));
    let feature = snap
        .worktree_of_branch("feature")
        .expect("feature worktree");
    assert!(feature.is_at(&wt_feature.canonicalize().unwrap()));
    assert_eq!(
        snap.worktree_of_branch("topic").map(|w| w.name()),
        Some("main-topic".into())
    );
    let detached = snap
        .worktrees
        .iter()
        .find(|w| w.name() == "main-detached")
        .unwrap();
    assert!(detached.detached && detached.head == Some(head));
    assert!(
        snap.worktree_of_branch("main").is_none(),
        "current worktree is not 'other'"
    );

    // A snapshot loaded from the linked worktree sees itself as current.
    let wt_loc = RepoLocation::discover(&wt_feature).unwrap();
    let (wt_handle, mut wt_rx) = EngineSupervisor::start(wt_loc, false).unwrap();
    let wt_snap = fetch_snapshot(&wt_handle, &mut wt_rx).await;
    assert_eq!(wt_snap.head_branch.as_deref(), Some("feature"));
    assert_eq!(
        wt_snap.current_worktree().and_then(|w| w.branch.clone()),
        Some("feature".into())
    );
    assert!(
        wt_snap
            .worktree_of_branch("main")
            .is_some_and(|w| w.is_main)
    );
    assert!(wt_handle.shutdown(Duration::from_secs(5)).await);

    // Lock → remove refused → unlock → remove.
    let locked = run_git_op(
        &handle,
        &mut rx,
        GitOp::LockWorktree {
            path: wt_feature.clone(),
            reason: Some("on usb disk".into()),
        },
    )
    .await;
    assert!(locked.success, "{locked:?}");
    let snap = fetch_snapshot(&handle, &mut rx).await;
    assert_eq!(
        snap.worktree_of_branch("feature")
            .and_then(|w| w.locked.clone())
            .as_deref(),
        Some("on usb disk")
    );
    let refused = run_git_op(
        &handle,
        &mut rx,
        GitOp::RemoveWorktree {
            path: wt_feature.clone(),
            force: false,
        },
    )
    .await;
    assert!(!refused.success);
    assert_eq!(
        refused.failure,
        Some(GitFailure::WorktreeLocked),
        "{refused:?}"
    );
    let unlocked = run_git_op(
        &handle,
        &mut rx,
        GitOp::UnlockWorktree {
            path: wt_feature.clone(),
        },
    )
    .await;
    assert!(unlocked.success, "{unlocked:?}");

    // Dirty → remove refused until forced.
    fs::write(wt_feature.join("dirty.txt"), "x\n").unwrap();
    let dirty = run_git_op(
        &handle,
        &mut rx,
        GitOp::RemoveWorktree {
            path: wt_feature.clone(),
            force: false,
        },
    )
    .await;
    assert_eq!(dirty.failure, Some(GitFailure::WorktreeDirty), "{dirty:?}");
    let forced = run_git_op(
        &handle,
        &mut rx,
        GitOp::RemoveWorktree {
            path: wt_feature.clone(),
            force: true,
        },
    )
    .await;
    assert!(forced.success, "{forced:?}");
    assert!(!wt_feature.exists());

    // A deleted directory becomes prunable, then prune drops it.
    fs::remove_dir_all(&wt_new).unwrap();
    let snap = fetch_snapshot(&handle, &mut rx).await;
    let topic = snap
        .worktrees
        .iter()
        .find(|w| w.branch.as_deref() == Some("topic"))
        .unwrap();
    assert!(topic.is_prunable(), "{topic:?}");
    let pruned = run_git_op(&handle, &mut rx, GitOp::PruneWorktrees).await;
    assert!(pruned.success, "{pruned:?}");
    let snap = fetch_snapshot(&handle, &mut rx).await;
    assert_eq!(snap.worktrees.len(), 2, "{:?}", snap.worktrees);
    assert!(snap.worktree_of_branch("topic").is_none());

    assert!(!handle.is_mutating());
    assert!(handle.shutdown(Duration::from_secs(5)).await);
}

#[tokio::test]
async fn snapshot_lists_submodule_paths() {
    let sub_guard = TempDir::new().unwrap();
    let sub = sub_guard.path();
    git(sub, &["init", "-b", "main"]);
    fs::write(sub.join("s.txt"), "s\n").unwrap();
    git(sub, &["add", "."]);
    git(sub, &["commit", "-m", "sub"]);

    let dir_guard = TempDir::new().unwrap();
    let dir = dir_guard.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("a.txt"), "a\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "init"]);
    git(
        dir,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            sub.to_str().unwrap(),
            "libs/sub",
        ],
    );

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    let snap = fetch_snapshot(&handle, &mut rx).await;
    assert_eq!(snap.submodules, vec!["libs/sub".to_string()]);
}

async fn check_patch(
    handle: &jbgit_engine::EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    key: jbgit_core::PatchCheckKey,
) -> Arc<jbgit_core::PatchCheck> {
    let epoch = handle
        .dispatch(jbgit_engine::TaskRequest::CheckPatch { key: key.clone() })
        .expect("CheckPatch epoch");
    recv_matching(rx, |ev| match ev {
        EngineEvent::ConsoleStarted(_) => {
            panic!("read-only CheckPatch must not emit ConsoleStarted")
        }
        EngineEvent::PatchChecked { check, epoch: e } if e == epoch && check.key == key => {
            Some(check)
        }
        _ => None,
    })
    .await
}

fn worktree_text(dir: &Path, rel: &str) -> String {
    fs::read_to_string(dir.join(rel))
        .unwrap()
        .replace("\r\n", "\n")
}

#[tokio::test]
async fn apply_patch_check_round_trip_index_mode_and_three_way_conflicts() {
    use jbgit_core::{ApplyMode, ApplyOptions, GitFailure, GitOp, PatchCheckKey, PatchInput};

    let dir_guard = TempDir::new().unwrap();
    let dir = dir_guard.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    fs::write(dir.join("f.txt"), "a\nb\nc\n").unwrap();
    fs::create_dir_all(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/g.txt"), "x\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "init"]);

    // Export a patch, then revert the working tree.
    fs::write(dir.join("f.txt"), "a\nB\nc\n").unwrap();
    fs::write(dir.join("sub/g.txt"), "x\ny\n").unwrap();
    let patch_dir = TempDir::new().unwrap();
    let patch_path = patch_dir.path().join("fix.patch");
    let diff = git_output(dir, &["diff"]);
    fs::write(&patch_path, &diff.stdout).unwrap();
    git(dir, &["checkout", "--", "."]);

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    let source = PatchInput::File(patch_path.clone());

    // Preflight lists the files with counts and changes nothing.
    let key = PatchCheckKey::new(
        source.clone(),
        ApplyOptions::with_mode(ApplyMode::WorkingTree),
    );
    let check = check_patch(&handle, &mut rx, key).await;
    assert!(check.applies(), "{check:?}");
    let rows: Vec<_> = check
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.added, f.deleted))
        .collect();
    assert_eq!(
        rows,
        vec![("f.txt", Some(1), Some(1)), ("sub/g.txt", Some(1), Some(0))]
    );
    assert_eq!(worktree_text(dir, "f.txt"), "a\nb\nc\n");

    // Apply to working tree + index.
    let outcome = run_git_op(
        &handle,
        &mut rx,
        GitOp::ApplyPatch {
            source: source.clone(),
            options: ApplyOptions::with_mode(ApplyMode::Index),
        },
    )
    .await;
    assert!(outcome.success, "{outcome:?}");
    assert_eq!(worktree_text(dir, "f.txt"), "a\nB\nc\n");
    let staged = git_output(dir, &["diff", "--cached", "--name-only"]);
    assert_eq!(
        String::from_utf8_lossy(&staged.stdout).trim(),
        "f.txt\nsub/g.txt"
    );

    // Commit a conflicting change on top of the original content.
    git(dir, &["reset", "--hard", "HEAD"]);
    fs::write(dir.join("f.txt"), "a\nZ\nc\n").unwrap();
    git(dir, &["commit", "-am", "conflicting"]);

    // A failing check reports the first error and does not modify anything.
    let failed = check_patch(
        &handle,
        &mut rx,
        PatchCheckKey::new(
            source.clone(),
            ApplyOptions::with_mode(ApplyMode::WorkingTree),
        ),
    )
    .await;
    assert_eq!(
        failed.error.as_deref(),
        Some("error: f.txt: patch does not apply")
    );
    assert_eq!(worktree_text(dir, "f.txt"), "a\nZ\nc\n");
    assert_eq!(worktree_text(dir, "sub/g.txt"), "x\n");

    // A three-way check flags the conflicting file; the apply leaves it unmerged.
    let three_way = check_patch(
        &handle,
        &mut rx,
        PatchCheckKey::new(source.clone(), ApplyOptions::with_mode(ApplyMode::ThreeWay)),
    )
    .await;
    assert!(three_way.applies(), "{three_way:?}");
    assert_eq!(three_way.conflict_count(), 1);
    assert!(
        three_way
            .files
            .iter()
            .any(|f| f.path == "f.txt" && f.conflicts)
    );

    let outcome = run_git_op(
        &handle,
        &mut rx,
        GitOp::ApplyPatch {
            source,
            options: ApplyOptions::with_mode(ApplyMode::ThreeWay),
        },
    )
    .await;
    assert!(!outcome.success);
    assert_eq!(
        outcome.failure,
        Some(GitFailure::PatchConflicts {
            paths: vec!["f.txt".into()]
        })
    );
    let status = fetch_stage_status(&handle, &mut rx, false).await;
    assert_eq!(
        status
            .conflicted
            .iter()
            .map(|e| e.path.as_str())
            .collect::<Vec<_>>(),
        vec!["f.txt"]
    );
    assert!(worktree_text(dir, "f.txt").contains("<<<<<<<"));

    // A missing patch file fails the op cleanly.
    let outcome = run_git_op(
        &handle,
        &mut rx,
        GitOp::ApplyPatch {
            source: PatchInput::File(patch_dir.path().join("missing.patch")),
            options: ApplyOptions::with_mode(ApplyMode::WorkingTree),
        },
    )
    .await;
    assert!(matches!(
        outcome.failure,
        Some(GitFailure::PatchDoesNotApply { .. })
    ));
}

async fn load_tree(
    handle: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    key: jbgit_core::TreeKey,
) -> Arc<jbgit_core::TreeListing> {
    let epoch = handle.request_tree(key.clone());
    recv_matching(rx, |ev| match ev {
        EngineEvent::TreeLoaded { listing, epoch: e } if e == epoch && listing.key == key => {
            Some(listing)
        }
        _ => None,
    })
    .await
}

async fn load_tree_blob(
    handle: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    key: jbgit_core::TreeBlobKey,
) -> Arc<jbgit_core::TreeBlob> {
    let epoch = handle.request_tree_blob(jbgit_core::RequestSlotId::TreeBlob, key.clone());
    recv_matching(rx, |ev| match ev {
        EngineEvent::TreeBlobLoaded {
            slot: jbgit_core::RequestSlotId::TreeBlob,
            blob,
            epoch: e,
        } if e == epoch && blob.key == key => Some(blob),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn tree_browser_lists_directories_lazily_with_submodules_and_binary_previews() {
    use jbgit_core::{TreeBlobContent, TreeBlobKey, TreeEntryKind, TreeKey};

    let sub_guard = TempDir::new().unwrap();
    let sub = sub_guard.path();
    git(sub, &["init", "-b", "main"]);
    fs::write(sub.join("s.txt"), "s\n").unwrap();
    git(sub, &["add", "."]);
    git(sub, &["commit", "-m", "sub"]);

    let dir_guard = TempDir::new().unwrap();
    let dir = dir_guard.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    fs::create_dir_all(dir.join("src/nested")).unwrap();
    fs::write(dir.join("README.md"), "# demo\n").unwrap();
    fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
    fs::write(dir.join("src/nested/deep.txt"), "deep\n").unwrap();
    fs::write(dir.join("logo.bin"), [0u8, 159, 146, 150, 0, 1, 2]).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "init"]);
    git(
        dir,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            sub.to_str().unwrap(),
            "libs/sub",
        ],
    );
    git(dir, &["commit", "-m", "add submodule"]);
    let head = rev(dir, "HEAD");
    // Later edit: the browser shows the revision, not the working tree.
    fs::write(dir.join("README.md"), "# changed\n").unwrap();

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    let key = |dir_path: &str| TreeKey {
        oid: head,
        dir: dir_path.to_string(),
    };

    let root = load_tree(&handle, &mut rx, key("")).await;
    let names: Vec<_> = root
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.kind))
        .collect();
    assert_eq!(
        names,
        vec![
            ("libs", TreeEntryKind::Tree),
            ("src", TreeEntryKind::Tree),
            (".gitmodules", TreeEntryKind::Blob),
            ("logo.bin", TreeEntryKind::Blob),
            ("README.md", TreeEntryKind::Blob),
        ]
    );
    let readme = root.entries.iter().find(|e| e.name == "README.md").unwrap();
    assert_eq!(readme.size, Some(7));

    // Subdirectories load lazily, one level at a time.
    let src = load_tree(&handle, &mut rx, key("src")).await;
    let src_paths: Vec<_> = src.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(src_paths, vec!["src/nested", "src/main.rs"]);
    let libs = load_tree(&handle, &mut rx, key("libs")).await;
    assert_eq!(libs.entries.len(), 1);
    assert_eq!(libs.entries[0].kind, TreeEntryKind::Submodule);
    assert_eq!(libs.entries[0].mode, 0o160_000);
    assert_eq!(libs.entries[0].oid, rev(sub, "HEAD"));

    let text = load_tree_blob(
        &handle,
        &mut rx,
        TreeBlobKey {
            oid: head,
            path: "README.md".into(),
        },
    )
    .await;
    assert_eq!(text.content, TreeBlobContent::Text("# demo\n".into()));
    let bin = load_tree_blob(
        &handle,
        &mut rx,
        TreeBlobKey {
            oid: head,
            path: "logo.bin".into(),
        },
    )
    .await;
    assert_eq!(bin.content, TreeBlobContent::Binary);
    assert_eq!(bin.size, 7);
    let missing = load_tree_blob(
        &handle,
        &mut rx,
        TreeBlobKey {
            oid: head,
            path: "nope.txt".into(),
        },
    )
    .await;
    assert_eq!(missing.content, TreeBlobContent::Missing);

    // Unknown directories fail without wedging the request slot.
    let epoch = handle.request_tree(key("does/not/exist"));
    let failed = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::TreeLoadFailed {
            epoch: e, message, ..
        } if e == epoch => Some(message),
        _ => None,
    })
    .await;
    assert!(!failed.is_empty());
}

#[tokio::test]
async fn commit_signatures_batch_verification_reports_unsigned_and_respects_epoch() {
    let dir = TempDir::new().unwrap();
    let d = dir.path();
    git(d, &["init", "-b", "main"]);
    fs::write(d.join("a.txt"), "one\n").unwrap();
    git(d, &["add", "a.txt"]);
    git(d, &["commit", "-m", "first unsigned commit"]);
    let c1 = rev(d, "HEAD");

    fs::write(d.join("a.txt"), "two\n").unwrap();
    git(d, &["commit", "-am", "second unsigned commit"]);
    let c2 = rev(d, "HEAD");

    let loc = RepoLocation::discover(d).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let epoch = handle.request_commit_signatures(vec![c2, c1]);
    let loaded = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::CommitSignaturesLoaded {
            signatures,
            epoch: e,
        } if e == epoch => Some(signatures),
        _ => None,
    })
    .await;
    assert_eq!(loaded.len(), 2);
    for expected in [c2, c1] {
        let (_, sig) = loaded
            .iter()
            .find(|(oid, _)| *oid == expected)
            .expect("missing requested oid in signature batch");
        assert_eq!(sig, &jbgit_core::CommitSignature::unsigned());
    }

    let details = fetch_commit_details(
        &handle,
        &mut rx,
        RequestSlotId::LogCommitDetails,
        DetailsKey::single(c2),
    )
    .await;
    assert_eq!(
        details.details[0].signature,
        jbgit_core::CommitSignature::unsigned()
    );
}

#[tokio::test]
async fn submodule_dirty_workdir_new_commit_and_update_op() {
    let dir = TempDir::new().unwrap();
    let d = dir.path();
    let sub_src = TempDir::new().unwrap();
    git(sub_src.path(), &["init", "-b", "main"]);
    fs::write(sub_src.path().join("s.txt"), "v1\n").unwrap();
    git(sub_src.path(), &["add", "s.txt"]);
    git(sub_src.path(), &["commit", "-m", "sub v1"]);
    let sub_recorded = rev(sub_src.path(), "HEAD");

    git(d, &["init", "-b", "main"]);
    fs::write(d.join("root.txt"), "root\n").unwrap();
    git(d, &["add", "root.txt"]);
    git(d, &["commit", "-m", "root init"]);
    git(
        d,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            &sub_src.path().to_string_lossy(),
            "libs/sub",
        ],
    );
    git(d, &["commit", "-m", "add submodule"]);

    let loc = RepoLocation::discover(d).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let clean = fetch_stage_status(&handle, &mut rx, false).await;
    assert_eq!(
        clean.submodules.get("libs/sub"),
        Some(&jbgit_core::SubmoduleState {
            new_commits: false,
            dirty_workdir: false,
            uninitialized: false,
        })
    );
    assert!(clean.unstaged.is_empty());

    // 1. Uncommitted dirty change inside submodule worktree.
    fs::write(d.join("libs/sub/s.txt"), "dirty\n").unwrap();
    let dirty = fetch_stage_status(&handle, &mut rx, false).await;
    let dirty_state = dirty.submodules.get("libs/sub").unwrap();
    assert!(dirty_state.dirty_workdir);
    assert!(!dirty_state.new_commits);
    assert!(dirty.unstaged.iter().any(|e| e.path == "libs/sub"));

    // 2. Commit inside submodule so submodule HEAD moves ahead ("new commits").
    git(&d.join("libs/sub"), &["commit", "-am", "sub v2"]);
    let sub_ahead = rev(&d.join("libs/sub"), "HEAD");
    assert_ne!(sub_ahead, sub_recorded);

    let ahead_status = fetch_stage_status(&handle, &mut rx, false).await;
    let ahead_state = ahead_status.submodules.get("libs/sub").unwrap();
    assert!(ahead_state.new_commits);
    assert!(!ahead_state.dirty_workdir);
    assert!(ahead_status.unstaged.iter().any(|e| e.path == "libs/sub"));

    // Stage diff for submodule returns read-only pointer metadata without text hunks.
    let diff = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "libs/sub".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;
    let sub_info = diff
        .submodule
        .as_ref()
        .expect("submodule metadata must be populated");
    assert_eq!(sub_info.head_oid, Some(sub_recorded));
    assert_eq!(sub_info.workdir_oid, Some(sub_ahead));
    assert!(sub_info.state.new_commits);
    assert!(diff.hunks.is_empty());

    // 3. Running GitOp::SubmoduleUpdate resets the submodule back to the recorded commit.
    let outcome = run_git_op(
        &handle,
        &mut rx,
        jbgit_core::GitOp::SubmoduleUpdate {
            path: Some("libs/sub".into()),
        },
    )
    .await;
    assert!(outcome.success, "{outcome:?}");

    let restored = fetch_stage_status(&handle, &mut rx, false).await;
    assert_eq!(
        restored.submodules.get("libs/sub"),
        Some(&jbgit_core::SubmoduleState {
            new_commits: false,
            dirty_workdir: false,
            uninitialized: false,
        })
    );
}

#[tokio::test]
async fn lfs_gitattributes_and_pointer_placeholders_avoid_smudge() {
    let dir = TempDir::new().unwrap();
    let d = dir.path();
    git(d, &["init", "-b", "main"]);
    fs::write(
        d.join(".gitattributes"),
        "*.bin filter=lfs diff=lfs merge=lfs -text\n",
    )
    .unwrap();
    let hash1 = "1111111111111111111111111111111111111111111111111111111111111111";
    let ptr1_bytes =
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{hash1}\nsize 1048576\n");
    fs::create_dir_all(d.join("assets")).unwrap();
    fs::write(d.join("assets/blob.bin"), &ptr1_bytes).unwrap();
    git(d, &["add", ".gitattributes", "assets/blob.bin"]);
    git(d, &["commit", "-m", "add lfs asset pointer"]);
    let c1 = rev(d, "HEAD");

    let loc = RepoLocation::discover(d).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let snap = fetch_snapshot(&handle, &mut rx).await;
    assert!(snap.has_lfs);

    let diff = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(c1),
            path: "assets/blob.bin".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    let lfs = diff.lfs.as_ref().expect("LfsDiff metadata");
    assert!(lfs.filter_detected);
    assert!(lfs.old.is_none());
    let new_ptr = lfs.new.as_ref().unwrap();
    assert_eq!(new_ptr.oid_sha256, hash1);
    assert_eq!(new_ptr.size, 1_048_576);
    assert!(diff.hunks.is_empty());
    assert!(!diff.is_binary);

    let hash2 = "2222222222222222222222222222222222222222222222222222222222222222";
    let ptr2_bytes =
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{hash2}\nsize 2097152\n");
    fs::write(d.join("assets/blob.bin"), &ptr2_bytes).unwrap();
    let stage_diff = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "assets/blob.bin".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;
    let stage_lfs = stage_diff.lfs.as_ref().expect("Stage LfsDiff metadata");
    assert!(stage_lfs.filter_detected);
    assert_eq!(stage_lfs.old.as_ref().unwrap().oid_sha256, hash1);
    assert_eq!(stage_lfs.new.as_ref().unwrap().oid_sha256, hash2);
    assert!(stage_diff.hunks.is_empty());

    let blob = load_tree_blob(
        &handle,
        &mut rx,
        jbgit_core::TreeBlobKey {
            oid: c1,
            path: "assets/blob.bin".into(),
        },
    )
    .await;
    assert_eq!(
        blob.content,
        jbgit_core::TreeBlobContent::Lfs(jbgit_core::LfsPointer {
            oid_sha256: hash1.to_string(),
            size: 1_048_576,
        })
    );
}

#[tokio::test]
async fn shallow_clone_detected_and_unshallowed_via_git_op() {
    let upstream_dir = TempDir::new().unwrap();
    let up = upstream_dir.path();
    git(up, &["init", "-b", "main"]);
    for idx in 1..=3 {
        fs::write(up.join("f.txt"), format!("step {idx}\n")).unwrap();
        git(up, &["add", "f.txt"]);
        git(up, &["commit", "-m", &format!("commit {idx}")]);
    }

    let parent = TempDir::new().unwrap();
    let clone_path = parent.path().join("shallow");
    git(
        parent.path(),
        &[
            "clone",
            "--no-local",
            "--depth",
            "1",
            &up.to_string_lossy(),
            &clone_path.to_string_lossy(),
        ],
    );

    let loc = RepoLocation::discover(&clone_path).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let shallow_snap = fetch_snapshot(&handle, &mut rx).await;
    assert!(shallow_snap.is_shallow);
    assert_eq!(shallow_snap.commits.len(), 1);
    let boundary_oid = shallow_snap.commits[0].oid;
    assert!(shallow_snap.commits[0].parents.is_empty());

    // Warm multiple worker threads with shallow snapshots and commit details so
    // cached thread-local git2::Repository handles hold shallow_grafts.
    for _ in 0..8 {
        let _ = fetch_snapshot(&handle, &mut rx).await;
        let det = fetch_commit_details(
            &handle,
            &mut rx,
            RequestSlotId::LogCommitDetails,
            DetailsKey::single(boundary_oid),
        )
        .await;
        assert!(det.details[0].parents.is_empty());
    }

    let outcome = run_git_op(
        &handle,
        &mut rx,
        jbgit_core::GitOp::Unshallow {
            remote: "origin".into(),
        },
    )
    .await;
    assert!(outcome.success, "{outcome:?}");

    let full_snap = fetch_snapshot(&handle, &mut rx).await;
    assert!(!full_snap.is_shallow);
    assert_eq!(full_snap.commits.len(), 3);
    let boundary_after = full_snap
        .commits
        .iter()
        .find(|c| c.oid == boundary_oid)
        .expect("former shallow boundary commit still in snapshot");
    assert_eq!(
        boundary_after.parents.len(),
        1,
        "former shallow boundary commit must expose its real parent after unshallow"
    );

    let full_det = fetch_commit_details(
        &handle,
        &mut rx,
        RequestSlotId::LogCommitDetails,
        DetailsKey::single(boundary_oid),
    )
    .await;
    assert_eq!(
        full_det.details[0].parents, boundary_after.parents,
        "commit details must expose real parent after unshallow"
    );
}

#[tokio::test]
async fn sequential_stage_and_unstage_never_clobber_other_files_across_workers() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    fs::write(dir.join("README.md"), "init\n").unwrap();
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-m", "init"]);

    fs::write(dir.join("aab"), "a\n").unwrap();
    fs::write(dir.join("bsa"), "b\n").unwrap();
    fs::write(dir.join("ca"), "c\n").unwrap();
    git(dir, &["add", "aab"]);

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let git_staged = || git_lines_sorted(dir, &["diff", "--cached", "--name-only"]);

    // Warm worker threads so multiple thread-local git2::Repository handles cache the initial index `{aab}`.
    for _ in 0..8 {
        let _ = handle.request_stage_status(false);
        let _ = handle.request_stage_file_diff(StageDiffKey {
            path: "aab".into(),
            old_path: None,
            side: StageDiffSide::Staged,
            context: DiffContext::from_lines(3),
            whitespace: jbgit_core::WhitespaceMode::Default,
        });
    }
    let initial = fetch_stage_status(&handle, &mut rx, false).await;
    assert_eq!(initial.staged.len(), 1);
    assert_eq!(git_staged(), vec!["aab"]);

    // Repeat several cycles across workers: stage bsa, stage ca, unstage ca, unstage bsa, unstage aab, re-stage aab.
    // With stale thread-local libgit2 index caches, staging `ca` reverts `bsa` to unstaged,
    // and unstaging the sole staged file resurrects a previously unstaged file!
    for cycle in 0..4 {
        // 1. Stage `bsa` -> expect {aab, bsa}
        let _ = handle.dispatch(TaskRequest::StageTargets {
            targets: vec![stage_target(
                "bsa",
                StageNodeKind::Untracked,
                FileStatusKind::Untracked,
            )],
        });
        wait_stage_mutation(&mut rx).await;
        let st = fetch_stage_status(&handle, &mut rx, false).await;
        assert_eq!(
            git_staged(),
            vec!["aab", "bsa"],
            "cycle {cycle}: staging bsa must keep aab staged"
        );
        assert_eq!(
            st.staged.len(),
            2,
            "cycle {cycle}: UI stage snapshot after staging bsa"
        );

        // 2. Stage `ca` -> expect {aab, bsa, ca} (must NOT unstage `bsa`!)
        let _ = handle.dispatch(TaskRequest::StageTargets {
            targets: vec![stage_target(
                "ca",
                StageNodeKind::Untracked,
                FileStatusKind::Untracked,
            )],
        });
        wait_stage_mutation(&mut rx).await;
        let st = fetch_stage_status(&handle, &mut rx, false).await;
        assert_eq!(
            git_staged(),
            vec!["aab", "bsa", "ca"],
            "cycle {cycle}: staging ca must not revert bsa to unstaged"
        );
        assert_eq!(
            st.staged.len(),
            3,
            "cycle {cycle}: UI stage snapshot after staging ca"
        );

        // 3. Unstage `ca` -> expect {aab, bsa}
        let _ = handle.dispatch(TaskRequest::UnstageTargets {
            targets: vec![stage_target(
                "ca",
                StageNodeKind::Staged,
                FileStatusKind::Added,
            )],
        });
        wait_stage_mutation(&mut rx).await;
        let st = fetch_stage_status(&handle, &mut rx, false).await;
        assert_eq!(
            git_staged(),
            vec!["aab", "bsa"],
            "cycle {cycle}: unstaging ca must leave aab and bsa staged"
        );
        assert_eq!(st.staged.len(), 2);

        // 4. Unstage `bsa` -> expect {aab} (must NOT re-stage `ca`!)
        let _ = handle.dispatch(TaskRequest::UnstageTargets {
            targets: vec![stage_target(
                "bsa",
                StageNodeKind::Staged,
                FileStatusKind::Added,
            )],
        });
        wait_stage_mutation(&mut rx).await;
        let st = fetch_stage_status(&handle, &mut rx, false).await;
        assert_eq!(
            git_staged(),
            vec!["aab"],
            "cycle {cycle}: unstaging bsa must not resurrect ca as staged"
        );
        assert_eq!(st.staged.len(), 1);

        // 5. Unstage sole staged file `aab` -> expect {} (must NOT stage bsa or ca!)
        let _ = handle.dispatch(TaskRequest::UnstageTargets {
            targets: vec![stage_target(
                "aab",
                StageNodeKind::Staged,
                FileStatusKind::Added,
            )],
        });
        wait_stage_mutation(&mut rx).await;
        let st = fetch_stage_status(&handle, &mut rx, false).await;
        assert!(
            git_staged().is_empty(),
            "cycle {cycle}: unstaging sole staged file aab must leave 0 staged files, got {:?}",
            git_staged()
        );
        assert!(st.staged.is_empty());

        // 6. Stage `aab` again for next cycle -> expect {aab}
        let _ = handle.dispatch(TaskRequest::StageTargets {
            targets: vec![stage_target(
                "aab",
                StageNodeKind::Untracked,
                FileStatusKind::Untracked,
            )],
        });
        wait_stage_mutation(&mut rx).await;
        let _ = fetch_stage_status(&handle, &mut rx, false).await;
        assert_eq!(git_staged(), vec!["aab"]);
    }

    // 7. Rapid back-to-back (unawaited) stage dispatches must serialize cleanly without
    // losing updates or tripping `index.lock`.
    let _ = handle.dispatch(TaskRequest::StageTargets {
        targets: vec![stage_target(
            "bsa",
            StageNodeKind::Untracked,
            FileStatusKind::Untracked,
        )],
    });
    let _ = handle.dispatch(TaskRequest::StageTargets {
        targets: vec![stage_target(
            "ca",
            StageNodeKind::Untracked,
            FileStatusKind::Untracked,
        )],
    });
    wait_stage_mutation(&mut rx).await;
    wait_stage_mutation(&mut rx).await;
    assert_eq!(
        git_staged(),
        vec!["aab", "bsa", "ca"],
        "back-to-back concurrent stage mutations must preserve all staged files"
    );

    // 8. Fast-path git2 commit after staging across workers must commit the latest index,
    // not a stale thread-local snapshot.
    let outcome = exec_commit(
        &handle,
        &mut rx,
        1,
        CommitRequest {
            message: "add all three files".into(),
            amend: false,
            signoff: false,
            run_hooks: false,
            allow_empty: false,
            author_override: None,
            stage_all_tracked: false,
            and_push: false,
            ..Default::default()
        },
    )
    .await;
    assert!(outcome.success, "commit failed: {outcome:?}");
    assert_eq!(
        git_lines_sorted(dir, &["ls-tree", "--name-only", "HEAD"]),
        vec!["README.md", "aab", "bsa", "ca"]
    );
}

#[tokio::test]
async fn unborn_head_stage_and_unstage_across_workers_stays_consistent() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("aab"), "a\n").unwrap();
    fs::write(dir.join("bsa"), "b\n").unwrap();

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let git_cached = || git_lines_sorted(dir, &["ls-files"]);

    // Warm worker caches on unborn repo (before `.git/index` exists).
    for _ in 0..4 {
        let _ = fetch_stage_status(&handle, &mut rx, false).await;
    }

    let _ = handle.dispatch(TaskRequest::StageTargets {
        targets: vec![stage_target(
            "aab",
            StageNodeKind::Untracked,
            FileStatusKind::Untracked,
        )],
    });
    wait_stage_mutation(&mut rx).await;
    assert_eq!(git_cached(), vec!["aab"]);

    let _ = handle.dispatch(TaskRequest::StageTargets {
        targets: vec![stage_target(
            "bsa",
            StageNodeKind::Untracked,
            FileStatusKind::Untracked,
        )],
    });
    wait_stage_mutation(&mut rx).await;
    assert_eq!(git_cached(), vec!["aab", "bsa"]);

    let _ = handle.dispatch(TaskRequest::UnstageTargets {
        targets: vec![stage_target(
            "aab",
            StageNodeKind::Staged,
            FileStatusKind::Added,
        )],
    });
    wait_stage_mutation(&mut rx).await;
    assert_eq!(git_cached(), vec!["bsa"]);

    let _ = handle.dispatch(TaskRequest::UnstageTargets {
        targets: vec![stage_target(
            "bsa",
            StageNodeKind::Staged,
            FileStatusKind::Added,
        )],
    });
    wait_stage_mutation(&mut rx).await;
    assert!(git_cached().is_empty());
}

#[tokio::test]
async fn merge_no_commit_without_hooks_preserves_two_parents_and_cleans_merge_head() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);

    fs::write(dir.join("base.txt"), "base\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "base"]);

    git(dir, &["checkout", "-b", "feature"]);
    fs::write(dir.join("feat.txt"), "feat\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "feature commit"]);
    let feat_oid = rev(dir, "HEAD");

    git(dir, &["checkout", "main"]);
    fs::write(dir.join("main.txt"), "main\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "main commit"]);
    let main_oid = rev(dir, "HEAD");

    git(dir, &["merge", "--no-commit", "--no-ff", "feature"]);
    let loc = RepoLocation::discover(dir).unwrap();
    assert!(loc.git_dir.join("MERGE_HEAD").exists());

    let precheck = probe_commit_precheck_sync(&loc);
    assert!(!precheck.has_commit_hooks);
    assert!(!precheck.gpg_sign);
    assert!(
        precheck.has_sequencer_state,
        "MERGE_HEAD must be detected as active sequencer state"
    );

    let (handle, mut rx) = EngineSupervisor::start(loc.clone(), false).unwrap();
    let _ = handle.dispatch(TaskRequest::ExecuteCommit {
        id: 1,
        request: CommitRequest {
            message: "Merge feature into main".into(),
            amend: false,
            signoff: false,
            run_hooks: true,
            allow_empty: false,
            author_override: None,
            stage_all_tracked: false,
            and_push: false,
            ..Default::default()
        },
    });
    let outcome = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::CommitCompleted(o) => Some(o),
        _ => None,
    })
    .await;
    assert!(outcome.success, "merge commit must succeed: {outcome:?}");
    assert!(
        !loc.git_dir.join("MERGE_HEAD").exists(),
        ".git/MERGE_HEAD must be cleaned up after merge commit"
    );

    let parents_out = git_output(dir, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert!(parents_out.status.success());
    let parts: Vec<String> = String::from_utf8_lossy(&parents_out.stdout)
        .split_whitespace()
        .map(String::from)
        .collect();
    assert_eq!(
        parts.len(),
        3,
        "HEAD must be a 2-parent merge commit, got: {parts:?}"
    );
    assert_eq!(parts[1], main_oid.to_string());
    assert_eq!(parts[2], feat_oid.to_string());
}

#[tokio::test]
async fn linked_worktree_detects_common_dir_pre_commit_hook_and_blocks_commit() {
    let tmp = TempDir::new().unwrap();
    let main_dir = tmp.path().join("main");
    let wt_dir = tmp.path().join("linked-wt");
    fs::create_dir_all(&main_dir).unwrap();

    git(&main_dir, &["init", "-b", "main"]);
    git(&main_dir, &["config", "user.name", "Tester"]);
    git(&main_dir, &["config", "user.email", "tester@example.com"]);
    fs::write(main_dir.join("a.txt"), "one\n").unwrap();
    git(&main_dir, &["add", "."]);
    git(&main_dir, &["commit", "-m", "init"]);

    git(
        &main_dir,
        &[
            "worktree",
            "add",
            "-b",
            "wt-branch",
            wt_dir.to_str().unwrap(),
        ],
    );

    let main_loc = RepoLocation::discover(&main_dir).unwrap();
    let wt_loc = RepoLocation::discover(&wt_dir).unwrap();
    assert_ne!(
        wt_loc.git_dir, wt_loc.common_dir,
        "linked worktree must have distinct git_dir and common_dir"
    );
    assert_eq!(wt_loc.common_dir, main_loc.common_dir);

    let hooks_dir = main_loc.common_dir.join("hooks");
    fs::create_dir_all(&hooks_dir).unwrap();
    let hook_path = hooks_dir.join("pre-commit");
    fs::write(
        &hook_path,
        "#!/bin/sh\necho 'blocked by common pre-commit hook' >&2\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let precheck = probe_commit_precheck_sync(&wt_loc);
    assert!(
        precheck.has_commit_hooks,
        "linked worktree must detect hooks in common_dir/hooks"
    );

    fs::write(wt_dir.join("b.txt"), "two\n").unwrap();
    git(&wt_dir, &["add", "b.txt"]);

    let (handle, mut rx) = EngineSupervisor::start(wt_loc, false).unwrap();
    let _ = handle.dispatch(TaskRequest::ExecuteCommit {
        id: 1,
        request: CommitRequest {
            message: "should be blocked by hook".into(),
            amend: false,
            signoff: false,
            run_hooks: true,
            allow_empty: false,
            author_override: None,
            stage_all_tracked: false,
            and_push: false,
            ..Default::default()
        },
    });
    let outcome = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::CommitCompleted(o) => Some(o),
        _ => None,
    })
    .await;
    assert!(
        !outcome.success,
        "linked worktree commit must be blocked by common_dir pre-commit hook"
    );
    assert!(
        outcome
            .error_output
            .as_deref()
            .is_some_and(|e| e.contains("blocked by common pre-commit hook")),
        "unexpected hook output: {outcome:?}"
    );
}

#[tokio::test]
async fn dangling_symlink_stages_as_120000_and_rejects_partial_stage_buffer() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    fs::write(dir.join("init.txt"), "init\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "init"]);

    let link_path = dir.join("dangling_link");
    #[cfg(unix)]
    let created_symlink = std::os::unix::fs::symlink("nonexistent/target.txt", &link_path).is_ok();
    #[cfg(windows)]
    let created_symlink =
        std::os::windows::fs::symlink_file("nonexistent/target.txt", &link_path).is_ok();

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    if created_symlink {
        // 1. Stage dangling symlink -> must record mode 120000 in index instead of removing it.
        let _ = handle.dispatch(TaskRequest::StageTargets {
            targets: vec![stage_target(
                "dangling_link",
                StageNodeKind::Untracked,
                FileStatusKind::Untracked,
            )],
        });
        wait_stage_mutation(&mut rx).await;

        let ls = git_output(dir, &["ls-files", "--stage", "dangling_link"]);
        let ls_str = String::from_utf8_lossy(&ls.stdout);
        assert!(
            ls_str.starts_with("120000 "),
            "dangling symlink must be staged with mode 120000, got: {ls_str:?}"
        );

        let diff = fetch_stage_diff(
            &handle,
            &mut rx,
            StageDiffKey {
                path: "dangling_link".into(),
                old_path: None,
                side: StageDiffSide::Staged,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
        )
        .await;
        assert!(diff.is_symlink);
        assert!(
            diff.local_exists,
            "dangling symlink must not be treated as Missing"
        );
        assert_eq!(diff.local_bytes, b"nonexistent/target.txt");
        assert_eq!(diff.staged_bytes, b"nonexistent/target.txt");
        assert!(diff.mode_change.as_ref().is_some_and(|mc| mc.is_symlink));
    } else {
        // Fallback when Windows lacks symlink privilege: stage a 120000 entry via git plumbing
        // so symlink diff metadata & ApplyStageBuffer rejection are still verified.
        let hash_out = Command::new("git")
            .args(["hash-object", "-w", "--stdin"])
            .current_dir(dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::Write;
            let mut stdin = hash_out.stdin.as_ref().unwrap();
            stdin.write_all(b"nonexistent/target.txt").unwrap();
        }
        let out = hash_out.wait_with_output().unwrap();
        let blob_oid = String::from_utf8_lossy(&out.stdout).trim().to_string();
        git(
            dir,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("120000,{blob_oid},dangling_link"),
            ],
        );
        let diff = fetch_stage_diff(
            &handle,
            &mut rx,
            StageDiffKey {
                path: "dangling_link".into(),
                old_path: None,
                side: StageDiffSide::Staged,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
        )
        .await;
        assert!(diff.is_symlink);
        assert!(diff.mode_change.as_ref().is_some_and(|mc| mc.is_symlink));
    }

    // 2. Partial line-level ApplyStageBuffer on a symlink must be rejected cleanly.
    let _ = handle.dispatch(TaskRequest::ApplyStageBuffer {
        path: "dangling_link".into(),
        new_staged_bytes: b"other/target.txt".to_vec(),
        file_mode: GIT_MODE_SYMLINK,
        remove_from_index: false,
    });
    let err = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::Error(msg) => Some(msg),
        _ => None,
    })
    .await;
    assert!(
        err.to_lowercase().contains("symbolic link") || err.to_lowercase().contains("type change"),
        "expected symlink rejection error, got: {err}"
    );
}

#[tokio::test]
async fn first_snapshot_loads_commit_files_once_on_worker() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join(".git/jbgit-commit-draft"), "draft").unwrap();
    fs::write(dir.join(".git/jbgit-commit-history"), "history").unwrap();
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    for initial in [true, false] {
        let requested = handle.request_repo_snapshot_full();
        let mut seen = false;
        recv_matching(&mut rx, |ev| match ev {
            EngineEvent::CommitFilesLoaded { draft, history } => {
                assert!(!seen);
                assert_eq!(draft.as_deref(), Some("draft"));
                assert_eq!(history.as_deref(), Some("history"));
                seen = true;
                None
            }
            EngineEvent::RepoSnapshotLoaded { epoch, .. } if epoch == requested => Some(()),
            _ => None,
        })
        .await;
        assert_eq!(seen, initial);
    }
}

#[tokio::test]
async fn failed_commit_preparation_preserves_partial_staging() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.org"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    fs::write(dir.join("a"), b"base").unwrap();
    git(dir, &["add", "--", "a"]);
    git(dir, &["commit", "-m", "base"]);
    fs::write(dir.join("a"), b"partial\r\n").unwrap();
    git(dir, &["add", "--", "a"]);
    fs::write(dir.join("a"), b"worktree").unwrap();
    let hook = dir.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    git(dir, &["config", "core.hooksPath", ".git/hooks"]);
    fs::write(dir.join("generated"), b"not selected").unwrap();
    let original_head = rev(dir, "HEAD");
    let original_index = git_lines_sorted(dir, &["ls-files", "--stage"]);
    fs::write(
        &hook,
        "#!/bin/sh\ngit add -- a generated || exit 2\necho rejected >&2\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    let invalid = exec_commit(
        &handle,
        &mut rx,
        0,
        CommitRequest {
            message: "bad author".into(),
            author_override: Some("invalid".into()),
            fix_autocrlf: true,
            stage_all_tracked: true,
            gpg_sign: Some(false),
            ..Default::default()
        },
    )
    .await;
    assert!(!invalid.success);
    assert_eq!(
        git_output(dir, &["config", "core.autocrlf"]).stdout,
        b"false\n"
    );
    assert_eq!(git_output(dir, &["show", ":a"]).stdout, b"partial\r\n");
    for (stage_all_tracked, fix_autocrlf) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let result = exec_commit(
            &handle,
            &mut rx,
            1,
            CommitRequest {
                message: "test".into(),
                stage_all_tracked,
                fix_autocrlf,
                run_hooks: true,
                gpg_sign: Some(false),
                ..Default::default()
            },
        )
        .await;
        assert!(!result.success);
        assert!(
            result
                .error_output
                .as_deref()
                .unwrap_or_default()
                .contains("rejected"),
            "{result:?}"
        );
        assert_eq!(git_output(dir, &["show", ":a"]).stdout, b"partial\r\n");
        assert_eq!(rev(dir, "HEAD"), original_head);
        assert_eq!(
            git_lines_sorted(dir, &["ls-files", "--stage"]),
            original_index
        );
        assert_eq!(fs::read(dir.join("a")).unwrap(), b"worktree");
        assert_eq!(fs::read(dir.join("generated")).unwrap(), b"not selected");
        assert!(!dir.join(".git/index.lock").exists());
    }
    fs::remove_file(hook).unwrap();
    let result = exec_commit(
        &handle,
        &mut rx,
        2,
        CommitRequest {
            message: "success".into(),
            stage_all_tracked: true,
            gpg_sign: Some(false),
            ..Default::default()
        },
    )
    .await;
    assert!(result.success, "{result:?}");
    assert_eq!(git_output(dir, &["show", "HEAD:a"]).stdout, b"worktree");
    assert_eq!(git_output(dir, &["show", ":a"]).stdout, b"worktree");
}

#[tokio::test]
async fn unstage_copy_preserves_source_staging() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("a"), b"original").unwrap();
    git(dir, &["add", "--", "a"]);
    git(dir, &["commit", "-m", "base"]);
    fs::copy(dir.join("a"), dir.join("b")).unwrap();
    fs::write(dir.join("a"), b"staged").unwrap();
    git(dir, &["add", "--", "a", "b"]);
    fs::write(dir.join("a"), b"additional edit").unwrap();
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    let status = fetch_stage_status(&handle, &mut rx, false).await;
    let copy = status.staged.iter().find(|e| e.path == "b").unwrap();
    assert_eq!(copy.kind, FileStatusKind::Copied);
    let _ = handle.dispatch(TaskRequest::UnstageTargets {
        targets: vec![StageTarget {
            old_path: copy.old_path.clone(),
            ..stage_target("b", StageNodeKind::Staged, copy.kind)
        }],
    });
    wait_stage_mutation(&mut rx).await;
    assert_eq!(git_output(dir, &["show", ":a"]).stdout, b"staged");
    assert!(!git_output(dir, &["show", ":b"]).status.success());
    assert_eq!(fs::read(dir.join("a")).unwrap(), b"additional edit");
}

#[cfg(windows)]
#[tokio::test]
async fn rollback_never_loses_an_editor_save_during_comparison() {
    use std::os::windows::fs::OpenOptionsExt;

    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    let file = dir.join("a");
    let saved = dir.join("editor");
    let original = vec![b'a'; MAX_DIFF_FILE_BYTES - 1];
    fs::write(&file, &original).unwrap();
    fs::write(&saved, b"editor saved").unwrap();

    // A handle denying read sharing detects an active reader without
    // changing the file. An editor saves by renaming its prepared file.
    let target = file.clone();
    let editor = std::thread::spawn(move || {
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            if let Err(e) = fs::OpenOptions::new()
                .read(true)
                .share_mode(6)
                .open(&target)
                && e.raw_os_error() == Some(32)
            {
                return fs::rename(&saved, &target);
            }
            std::thread::sleep(Duration::from_micros(60));
        }
        // If the reader finished between probes the save happens afterwards.
        fs::rename(&saved, &target)
    });
    handle.dispatch(TaskRequest::WriteWorktreeBuffer {
        request_id: 1,
        file_mode: GIT_MODE_REGULAR,
        path: "a".into(),
        expected: Some(original),
        new_local_bytes: Some(b"rolled".to_vec()),
    });
    let result = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::WorktreeWriteCompleted { result, .. } => Some(result),
        _ => None,
    })
    .await;
    editor.join().unwrap().unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"editor saved", "{result:?}");
}

#[tokio::test]
async fn rejected_plain_cli_commit_preserves_partial_index_after_hook_add() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.org"]);
    git(dir, &["config", "core.hooksPath", ".git/hooks"]);
    fs::write(dir.join("a"), b"base").unwrap();
    git(dir, &["add", "--", "a"]);
    git(dir, &["commit", "-m", "base"]);
    let head = rev(dir, "HEAD");
    fs::write(dir.join("a"), b"partial").unwrap();
    git(dir, &["add", "--", "a"]);
    let index = git_lines_sorted(dir, &["ls-files", "--stage"]);
    fs::write(dir.join("a"), b"worktree").unwrap();
    fs::write(dir.join("b"), b"untracked").unwrap();
    let hook = dir.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\ngit add -- a b || exit 2\necho reject-after-add >&2\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    let result = exec_commit(
        &handle,
        &mut rx,
        1,
        CommitRequest {
            message: "ordinary commit".into(),
            run_hooks: true,
            gpg_sign: Some(false),
            ..Default::default()
        },
    )
    .await;
    assert!(
        !result.success
            && result
                .error_output
                .as_deref()
                .unwrap_or_default()
                .contains("reject-after-add"),
        "{result:?}"
    );
    assert_eq!(rev(dir, "HEAD"), head);
    assert_eq!(git_lines_sorted(dir, &["ls-files", "--stage"]), index);
    assert_eq!(fs::read(dir.join("a")).unwrap(), b"worktree");
    assert_eq!(fs::read(dir.join("b")).unwrap(), b"untracked");
    assert!(!dir.join(".git/index.lock").exists());
}

#[tokio::test]
async fn rejected_cli_root_commit_does_not_create_real_index() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.org"]);
    git(dir, &["config", "core.hooksPath", ".git/hooks"]);
    fs::write(dir.join("a"), b"untracked").unwrap();
    let hook = dir.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\ngit add -- a || exit 2\necho reject-root >&2\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    let result = exec_commit(
        &handle,
        &mut rx,
        1,
        CommitRequest {
            message: "empty root".into(),
            run_hooks: true,
            allow_empty: true,
            gpg_sign: Some(false),
            ..Default::default()
        },
    )
    .await;
    assert!(
        !result.success
            && result
                .error_output
                .as_deref()
                .unwrap_or_default()
                .contains("reject-root"),
        "{result:?}"
    );
    assert!(!dir.join(".git/index").exists());
    assert!(!dir.join(".git/index.lock").exists());
    assert!(
        !git_output(dir, &["rev-parse", "--verify", "HEAD"])
            .status
            .success()
    );
}

#[tokio::test]
async fn staging_filtered_lines_preserves_external_add_while_filter_runs() {
    stage_during_filter("b").await;
}

#[tokio::test]
async fn staging_filtered_lines_rejects_concurrent_update_to_same_path() {
    stage_during_filter("a").await;
}

async fn stage_during_filter(external: &str) {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("a"), b"partial").unwrap();
    git(dir, &["add", "--", "a"]);
    fs::write(dir.join(".gitattributes"), "a filter=wait\n").unwrap();
    git(dir, &["config", "filter.wait.required", "true"]);
    git(
        dir,
        &[
            "config",
            "filter.wait.clean",
            "echo ready >ready; n=0; while ! test -f go; do n=$((n+1)); test $n -lt 100 || exit 1; sleep 0.1; done; tr a-z A-Z",
        ],
    );
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    handle.dispatch(TaskRequest::ApplyStageBuffer {
        path: "a".into(),
        new_staged_bytes: b"selected".to_vec(),
        file_mode: GIT_MODE_REGULAR,
        remove_from_index: false,
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while !dir.join("ready").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("clean filter did not start");
    fs::write(dir.join(external), b"external").unwrap();
    // Git may rehash racy-clean 'a' while writing b's index entry.
    git(dir, &["-c", "filter.wait.clean=cat", "add", "--", external]);
    fs::write(dir.join("go"), b"go").unwrap();
    if external == "a" {
        let error = recv_matching(&mut rx, |ev| match ev {
            EngineEvent::Error(err) => Some(err),
            EngineEvent::ExternalFsChanged(_) => panic!("overwrote a concurrent update"),
            _ => None,
        })
        .await;
        assert!(error.contains("a"), "{error}");
    } else {
        wait_stage_mutation(&mut rx).await;
        assert_eq!(git_output(dir, &["show", ":a"]).stdout, b"SELECTED");
    }
    assert_eq!(
        git_output(dir, &["show", &format!(":{external}")]).stdout,
        b"external"
    );
}

#[tokio::test]
async fn discard_rechecks_single_file_after_ignore_rules_or_index_change() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    for path in ["private", "tracked"] {
        fs::write(dir.join(path), b"keep").unwrap();
        let status = fetch_stage_status(&handle, &mut rx, false).await;
        assert!(status.untracked.iter().any(|e| e.path == path));
        if path == "private" {
            fs::write(dir.join(".gitignore"), "private\n").unwrap();
        } else {
            git(dir, &["add", "--", "tracked"]);
            fs::write(dir.join(path), b"keep").unwrap();
        }
        handle.dispatch(TaskRequest::DiscardTargets {
            targets: vec![stage_target(
                path,
                StageNodeKind::Untracked,
                FileStatusKind::Untracked,
            )],
        });
        recv_matching(&mut rx, |ev| match ev {
            EngineEvent::Error(_) | EngineEvent::ExternalFsChanged(_) => Some(()),
            _ => None,
        })
        .await;
        assert_eq!(fs::read(dir.join(path)).unwrap(), b"keep");
    }
}

#[tokio::test]
async fn discard_directory_never_trims_a_leaf_into_another_file() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::create_dir(dir.join("tmp")).unwrap();
    fs::write(dir.join(".gitignore"), "tmp/private\n").unwrap();
    fs::write(dir.join("tmp/private"), "keep").unwrap();
    #[cfg(unix)]
    let leaf = "tmp/private\\";
    #[cfg(windows)]
    let leaf = "tmp/private-copy";
    fs::write(dir.join(leaf), "discard").unwrap();
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    let status = fetch_stage_status(&handle, &mut rx, false).await;
    assert!(
        status
            .untracked
            .iter()
            .any(|item| item.path == leaf || item.path == "tmp/")
    );
    handle.dispatch(TaskRequest::DiscardTargets {
        targets: vec![stage_target(
            "tmp/",
            StageNodeKind::Untracked,
            FileStatusKind::Untracked,
        )],
    });
    wait_stage_mutation(&mut rx).await;
    assert_eq!(fs::read(dir.join("tmp/private")).unwrap(), b"keep");
    assert!(!dir.join(leaf).exists());

    // A selected directory might now be a regular file at the same path.
    fs::remove_file(dir.join("tmp/private")).unwrap();
    fs::remove_dir(dir.join("tmp")).unwrap();
    fs::write(dir.join("tmp"), "new file").unwrap();
    handle.dispatch(TaskRequest::DiscardTargets {
        targets: vec![stage_target(
            "tmp/",
            StageNodeKind::Untracked,
            FileStatusKind::Untracked,
        )],
    });
    recv_matching(&mut rx, |ev| match ev {
        EngineEvent::Error(_) | EngineEvent::ExternalFsChanged(_) => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(fs::read(dir.join("tmp")).unwrap(), b"new file");
}

#[cfg(windows)]
#[tokio::test]
async fn rollback_preserves_ntfs_streams() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    let target = dir.join("document.txt");
    fs::write(&target, b"changed").unwrap();
    let stream = dir.join("document.txt:review");
    fs::write(&stream, b"private metadata").unwrap();
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    for (before, after) in [("changed", "base"), ("base", "changed")] {
        handle.dispatch(TaskRequest::WriteWorktreeBuffer {
            request_id: 1,
            file_mode: GIT_MODE_REGULAR,
            path: "document.txt".into(),
            expected: Some(before.as_bytes().to_vec()),
            new_local_bytes: Some(after.as_bytes().to_vec()),
        });
        recv_matching(&mut rx, |ev| match ev {
            EngineEvent::WorktreeWriteCompleted { result, .. } => {
                result.unwrap();
                Some(())
            }
            _ => None,
        })
        .await;
        assert_eq!(fs::read(&target).unwrap(), after.as_bytes());
        assert_eq!(fs::read(&stream).unwrap(), b"private metadata");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn rollback_preserves_executable_permissions_and_restores_deleted_script() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    let file = dir.join("script");
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    for exists in [false, true] {
        if exists {
            fs::set_permissions(&file, fs::Permissions::from_mode(0o751)).unwrap();
        }
        handle.dispatch(TaskRequest::WriteWorktreeBuffer {
            request_id: 1,
            path: "script".into(),
            expected: exists.then(|| b"script".to_vec()),
            new_local_bytes: Some(if exists {
                b"changed".to_vec()
            } else {
                b"script".to_vec()
            }),
            file_mode: GIT_MODE_EXECUTABLE,
        });
        recv_matching(&mut rx, |ev| match ev {
            EngineEvent::WorktreeWriteCompleted { result, .. } => {
                result.unwrap();
                Some(())
            }
            _ => None,
        })
        .await;
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        if exists {
            assert_eq!(mode & 0o777, 0o751);
        } else {
            assert_ne!(mode & 0o100, 0);
        }
    }
}

#[tokio::test]
async fn rollback_refuses_to_break_hard_links() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("a"), b"before").unwrap();
    fs::hard_link(dir.join("a"), dir.join("other")).unwrap();
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    handle.dispatch(TaskRequest::WriteWorktreeBuffer {
        request_id: 1,
        path: "a".into(),
        expected: Some(b"before".to_vec()),
        new_local_bytes: Some(b"after".to_vec()),
        file_mode: GIT_MODE_REGULAR,
    });
    let result = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::WorktreeWriteCompleted { result, .. } => Some(result),
        _ => None,
    })
    .await;
    assert!(result.is_err());
    assert_eq!(fs::read(dir.join("a")).unwrap(), b"before");
    fs::write(dir.join("other"), b"linked").unwrap();
    assert_eq!(fs::read(dir.join("a")).unwrap(), b"linked");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn rollback_preserves_extended_attributes() {
    use rustix::fs::{XattrFlags, getxattr, setxattr};
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    let file = dir.join("a");
    fs::write(&file, b"before").unwrap();
    if let Err(e) = setxattr(&file, "user.jbgit", b"private", XattrFlags::empty()) {
        assert_eq!(e, rustix::io::Errno::NOTSUP);
        return;
    }
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    handle.dispatch(TaskRequest::WriteWorktreeBuffer {
        request_id: 1,
        path: "a".into(),
        expected: Some(b"before".to_vec()),
        new_local_bytes: Some(b"after".to_vec()),
        file_mode: GIT_MODE_REGULAR,
    });
    recv_matching(&mut rx, |ev| match ev {
        EngineEvent::WorktreeWriteCompleted { result, .. } => {
            result.unwrap();
            Some(())
        }
        _ => None,
    })
    .await;
    let mut value = [0u8; 7];
    assert_eq!(getxattr(&file, "user.jbgit", &mut value[..]).unwrap(), 7);
    assert_eq!(&value, b"private");
}

#[tokio::test]
async fn conflict_save_and_delete_reject_redirected_parent() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("repo");
    let outside = tmp.path().join("outside");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(&outside).unwrap();
    git(&dir, &["init", "-b", "main"]);
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(&dir).unwrap(), false).unwrap();
    let target = outside.join("file");
    fs::write(&target, b"external").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, dir.join("redirect")).unwrap();
    #[cfg(windows)]
    {
        // Creating a junction requires no Developer Mode or symlink privilege.
        let status = Command::new("cmd.exe")
            .current_dir(&dir)
            .args(["/d", "/c", "mklink", "/J", "redirect", r"..\outside"])
            .status()
            .unwrap();
        assert!(status.success());
    }
    for delete in [false, true] {
        handle.dispatch(TaskRequest::SaveConflictResolution {
            path: "redirect/file".into(),
            content: b"resolution".to_vec(),
            stage: true,
            delete,
        });
        let refused = recv_matching(&mut rx, |ev| match ev {
            EngineEvent::Error(_) => Some(true),
            EngineEvent::ExternalFsChanged(_) => Some(false),
            _ => None,
        })
        .await;
        assert_eq!(fs::read(&target).unwrap(), b"external");
        assert!(refused);
        assert!(git_lines_sorted(&dir, &["ls-files", "--stage"]).is_empty());
    }
}

#[tokio::test]
async fn rejected_cli_commit_cannot_remove_a_replacement_index_lock() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.org"]);
    git(dir, &["config", "core.hooksPath", ".git/hooks"]);
    fs::write(dir.join("a"), b"partial").unwrap();
    git(dir, &["add", "--", "a"]);
    let hook = dir.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\nif mv .git/index.lock .git/moved; then echo foreign >.git/index.lock; fi\necho rejected >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    let result = exec_commit(
        &handle,
        &mut rx,
        1,
        CommitRequest {
            message: "ordinary commit".into(),
            run_hooks: true,
            gpg_sign: Some(false),
            ..Default::default()
        },
    )
    .await;
    assert!(
        !result.success
            && result
                .error_output
                .as_deref()
                .unwrap_or_default()
                .contains("rejected"),
        "{result:?}"
    );
    assert_eq!(git_output(dir, &["show", ":a"]).stdout, b"partial");
    if dir.join(".git/moved").exists() {
        assert_eq!(
            fs::read_to_string(dir.join(".git/index.lock"))
                .unwrap()
                .trim(),
            "foreign"
        );
    } else {
        assert!(!dir.join(".git/index.lock").exists());
    }
}

#[track_caller]
fn find_recovery_index(git_dir: &Path) -> PathBuf {
    fs::read_dir(git_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path().join("index"))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("no recovery index found under {}", git_dir.display()))
}

#[tokio::test]
async fn commit_with_blocked_index_publish_keeps_oid_and_recovery_index() {
    for cli in [true, false] {
        #[cfg(not(windows))]
        if !cli {
            continue;
        }
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-b", "main"]);
        git(dir, &["config", "user.name", "Test"]);
        git(dir, &["config", "user.email", "test@example.org"]);
        git(dir, &["config", "core.hooksPath", ".git/hooks"]);
        git(dir, &["config", "commit.gpgsign", "false"]);
        fs::write(dir.join("a"), b"partial").unwrap();
        git(dir, &["add", "--", "a"]);
        fs::write(dir.join("a"), b"worktree").unwrap();
        #[cfg(windows)]
        let _held = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::File::options()
                .read(true)
                .share_mode(3)
                .open(dir.join(".git/index"))
                .unwrap()
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let hook = dir.join(".git/hooks/post-commit");
            fs::create_dir_all(hook.parent().unwrap()).unwrap();
            fs::write(
                &hook,
                "#!/bin/sh\nmv .git/index .git/old-index && mkdir .git/index\n",
            )
            .unwrap();
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let loc = RepoLocation::discover(dir).unwrap();
        let git_dir = loc.git_dir.clone();
        let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
        let out = exec_commit(
            &handle,
            &mut rx,
            1,
            CommitRequest {
                message: "published HEAD".into(),
                stage_all_tracked: true,
                and_push: true,
                run_hooks: cli,
                gpg_sign: cli.then_some(false),
                ..Default::default()
            },
        )
        .await;
        assert_eq!(out.commit_oid, Some(rev(dir, "HEAD")), "{out:?}");
        assert!(out.success && !out.and_push && out.preserved_message.is_none());
        assert!(out.error_output.is_some());
        let recovery = find_recovery_index(&git_dir);
        assert_eq!(
            git2::Index::open(&recovery)
                .unwrap()
                .get_path(Path::new("a"), 0)
                .unwrap()
                .id
                .to_string(),
            rev(dir, "HEAD:a").to_string()
        );
        assert!(
            out.error_output
                .unwrap()
                .contains(&recovery.display().to_string())
        );
        recv_matching(&mut rx, |ev| {
            matches!(ev, EngineEvent::ExternalFsChanged(RefreshScope::All)).then_some(())
        })
        .await;
        assert!(!dir.join(".git/index.lock").exists());
    }
}

#[tokio::test]
async fn timed_out_clean_filter_releases_only_our_index_lock() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("a"), b"partial").unwrap();
    git(dir, &["add", "--", "a"]);
    fs::write(dir.join("a"), b"worktree").unwrap();
    fs::write(dir.join(".gitattributes"), "a filter=slow\n").unwrap();
    git(
        dir,
        &[
            "config",
            "filter.slow.clean",
            "echo started >ready; sleep 15; cat",
        ],
    );
    git(dir, &["config", "filter.slow.required", "true"]);
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    handle.dispatch(TaskRequest::StageTargets {
        targets: vec![stage_target(
            "a",
            StageNodeKind::Unstaged,
            FileStatusKind::Modified,
        )],
    });
    tokio::time::timeout(Duration::from_secs(6), async {
        while !dir.join("ready").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(dir.join(".git/index.lock").exists());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(125)).await;
    tokio::time::resume();
    let error = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::Error(message) => Some(message),
        _ => None,
    })
    .await;
    assert!(error.contains("timed out"), "{error}");
    assert!(!dir.join(".git/index.lock").exists());
    assert_eq!(git_output(dir, &["show", ":a"]).stdout, b"partial");
    assert!(
        !fs::read_dir(dir.join(".git"))
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("jbgit-index-"))
    );
    git(dir, &["config", "filter.slow.clean", "cat"]);
    git(dir, &["add", "--", "a"]);
    assert_eq!(git_output(dir, &["show", ":a"]).stdout, b"worktree");
}

#[tokio::test]
async fn stage_diff_unreadable_file_is_not_a_deletion() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::create_dir(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/a"), b"preserve").unwrap();
    git(dir, &["add", "--", "sub/a"]);
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    #[cfg(windows)]
    let _held = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::File::options()
            .read(true)
            .share_mode(0)
            .open(dir.join("sub/a"))
            .unwrap()
    };
    #[cfg(unix)]
    {
        fs::rename(dir.join("sub"), dir.join("original")).unwrap();
        std::os::unix::fs::symlink("sub", dir.join("sub")).unwrap();
    }
    handle.request_stage_file_diff(StageDiffKey {
        path: "sub/a".into(),
        old_path: None,
        side: StageDiffSide::Unstaged,
        context: DiffContext::Three,
        whitespace: jbgit_core::WhitespaceMode::Default,
    });
    let message = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::Error(message) => Some(message),
        EngineEvent::StageFileDiffLoaded { diff, .. } => panic!(
            "unreadable appeared as a diff, exists={}",
            diff.local_exists
        ),
        _ => None,
    })
    .await;
    assert!(message.contains("sub/a"), "{message}");
    assert_eq!(git_output(dir, &["show", ":sub/a"]).stdout, b"preserve");
}

#[tokio::test]
async fn post_commit_timeout_preserves_advanced_head_and_recovery_index() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.org"]);
    git(dir, &["config", "core.hooksPath", ".git/hooks"]);
    fs::write(dir.join("a"), b"partial").unwrap();
    git(dir, &["add", "--", "a"]);
    fs::write(dir.join("a"), b"worktree").unwrap();
    let hook = dir.join(".git/hooks/post-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho ready > ready\nsleep 15\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let loc = RepoLocation::discover(dir).unwrap();
    let git_dir = loc.git_dir.clone();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    handle.dispatch(TaskRequest::ExecuteCommit {
        id: 1,
        request: CommitRequest {
            message: "committed despite timeout".into(),
            stage_all_tracked: true,
            run_hooks: true,
            and_push: true,
            gpg_sign: Some(false),
            ..Default::default()
        },
    });
    tokio::time::timeout(Duration::from_secs(6), async {
        while !dir.join("ready").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(3601)).await;
    tokio::time::resume();
    let out = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::CommitCompleted(out) => Some(out),
        _ => None,
    })
    .await;
    assert_eq!(out.commit_oid, Some(rev(dir, "HEAD")), "{out:?}");
    assert!(out.success && !out.and_push);
    assert_eq!(git_output(dir, &["show", "HEAD:a"]).stdout, b"worktree");
    assert_eq!(git_output(dir, &["show", ":a"]).stdout, b"partial");
    let recovery = find_recovery_index(&git_dir);
    assert!(
        out.error_output
            .unwrap()
            .contains(&recovery.display().to_string())
    );
    recv_matching(&mut rx, |ev| {
        matches!(ev, EngineEvent::ExternalFsChanged(RefreshScope::All)).then_some(())
    })
    .await;
}

#[tokio::test]
async fn stage_gitlink_treats_brackets_as_literal_path() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["init", "-b", "main", "[id]"]);
    git(
        &dir.join("[id]"),
        &["commit", "--allow-empty", "-m", "nested"],
    );
    fs::write(dir.join("i"), b"unselected").unwrap();
    fs::write(dir.join("d"), b"unselected").unwrap();
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    handle.dispatch(TaskRequest::StageTargets {
        targets: vec![stage_target(
            "[id]",
            StageNodeKind::Untracked,
            FileStatusKind::Untracked,
        )],
    });
    wait_stage_mutation(&mut rx).await;
    assert_eq!(git_lines_sorted(dir, &["ls-files"]), vec!["[id]"]);
    assert_eq!(rev(dir, ":[id]"), rev(&dir.join("[id]"), "HEAD"));
}

#[tokio::test]
async fn shutdown_waits_for_accepted_writes_before_first_poll() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    let (handle, _rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    for i in 1..=3 {
        handle.dispatch(TaskRequest::WriteWorktreeBuffer {
            request_id: i,
            path: format!("file-{i}"),
            expected: None,
            file_mode: GIT_MODE_REGULAR,
            new_local_bytes: Some(b"complete".to_vec()),
        });
    }
    // No yield between the last dispatch and shutdown.
    assert!(handle.shutdown(Duration::from_secs(5)).await);
    for i in 1..=3 {
        assert_eq!(
            fs::read(dir.join(format!("file-{i}"))).unwrap(),
            b"complete"
        );
    }
}

#[tokio::test]
async fn unrelated_head_move_during_pre_commit_timeout_keeps_draft() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.org"]);
    git(dir, &["config", "core.hooksPath", ".git/hooks"]);
    git(dir, &["commit", "--allow-empty", "-m", "first"]);
    let first = rev(dir, "HEAD");
    git(dir, &["commit", "--allow-empty", "-m", "second"]);
    fs::write(dir.join("a"), b"selected").unwrap();
    git(dir, &["add", "--", "a"]);
    let hook = dir.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho ready >ready\nsleep 15\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    handle.dispatch(TaskRequest::ExecuteCommit {
        id: 1,
        request: CommitRequest {
            message: "keep this draft".into(),
            run_hooks: true,
            and_push: true,
            gpg_sign: Some(false),
            ..Default::default()
        },
    });
    tokio::time::timeout(Duration::from_secs(6), async {
        while !dir.join("ready").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    git(dir, &["update-ref", "HEAD", &first.to_string()]);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(3601)).await;
    tokio::time::resume();
    let out = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::CommitCompleted(out) => Some(out),
        _ => None,
    })
    .await;
    assert!(
        !out.success && !out.and_push && out.commit_oid.is_none(),
        "{out:?}"
    );
    assert_eq!(out.preserved_message.as_deref(), Some("keep this draft"));
    assert_eq!(git_output(dir, &["show", ":a"]).stdout, b"selected");
    recv_matching(&mut rx, |ev| {
        matches!(ev, EngineEvent::ExternalFsChanged(RefreshScope::All)).then_some(())
    })
    .await;
}

#[tokio::test]
async fn rollback_rejects_external_edit_without_overwriting_it() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    fs::write(dir.join("a"), b"external edit").unwrap();
    let _ = handle.dispatch(TaskRequest::WriteWorktreeBuffer {
        request_id: 1,
        file_mode: GIT_MODE_REGULAR,
        path: "a".into(),
        expected: Some(b"original".to_vec()),
        new_local_bytes: Some(b"rolled back".to_vec()),
    });
    recv_matching(&mut rx, |ev| match ev {
        EngineEvent::WorktreeWriteCompleted { result, .. } => Some(result.unwrap_err()),
        _ => None,
    })
    .await;
    assert_eq!(fs::read(dir.join("a")).unwrap(), b"external edit");
}

#[tokio::test]
async fn rollback_checks_undo_and_distinguishes_empty_from_missing() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    let file = dir.join("a");
    let write = |expected: Option<&[u8]>, new: Option<&[u8]>| {
        let _ = handle.dispatch(TaskRequest::WriteWorktreeBuffer {
            request_id: 1,
            file_mode: GIT_MODE_REGULAR,
            path: "a".into(),
            expected: expected.map(Vec::from),
            new_local_bytes: new.map(Vec::from),
        });
    };
    let completed = |ev| match ev {
        EngineEvent::WorktreeWriteCompleted { result, .. } => Some(result),
        _ => None,
    };
    write(None, Some(b""));
    recv_matching(&mut rx, completed).await.unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"");
    write(None, Some(b"unexpected"));
    recv_matching(&mut rx, completed).await.unwrap_err();
    write(Some(b""), Some(b"rollback"));
    recv_matching(&mut rx, completed).await.unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"rollback");
    fs::write(&file, b"external").unwrap();
    write(Some(b"rollback"), None);
    recv_matching(&mut rx, completed).await.unwrap_err();
    assert_eq!(fs::read(&file).unwrap(), b"external");
    write(Some(b"external"), None);
    recv_matching(&mut rx, completed).await.unwrap();
    assert!(!file.exists());
}

#[tokio::test]
async fn discard_targets_preserves_ignored_tracked_and_nested_repository_files() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join(".gitignore"), "*.local\n").unwrap();
    fs::create_dir_all(dir.join("tmp/sub")).unwrap();
    fs::write(dir.join("tmp/sub/x"), "discard").unwrap();
    fs::write(dir.join("tmp/keep.local"), "private").unwrap();
    fs::write(dir.join("tmp/staged"), "staged").unwrap();
    git(dir, &["add", "--", "tmp/staged"]);
    git(dir, &["init", "tmp/nested"]);
    fs::write(dir.join("tmp/nested/file"), "nested").unwrap();
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    let _ = handle.dispatch(TaskRequest::DiscardTargets {
        targets: vec![stage_target(
            "tmp/",
            StageNodeKind::Untracked,
            FileStatusKind::Untracked,
        )],
    });
    wait_stage_mutation(&mut rx).await;
    assert!(!dir.join("tmp/sub").exists());
    for (path, contents) in [
        ("tmp/keep.local", "private"),
        ("tmp/staged", "staged"),
        ("tmp/nested/file", "nested"),
    ] {
        assert_eq!(fs::read_to_string(dir.join(path)).unwrap(), contents);
    }
    assert!(dir.join("tmp/nested/.git").is_dir());
}

#[tokio::test]
async fn discard_targets_removes_collapsed_untracked_directory_and_blocks_escape() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("repo");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let outside_secret = outside.join("keep.txt");
    fs::write(&outside_secret, "precious\n").unwrap();

    git(&dir, &["init", "-b", "main"]);
    fs::write(dir.join("init.txt"), "init\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-m", "init"]);

    let nested_dir = dir.join("untracked_dir").join("sub");
    fs::create_dir_all(&nested_dir).unwrap();
    fs::write(nested_dir.join("a.txt"), "temp\n").unwrap();
    fs::write(dir.join("untracked_dir").join("b.txt"), "temp2\n").unwrap();

    // If the OS allows symlinks, place a link inside the untracked dir pointing to `outside`
    // to verify recursive discard NEVER follows external links.
    let link_inside = dir.join("untracked_dir").join("ext_link");
    #[cfg(unix)]
    let _ = std::os::unix::fs::symlink(&outside, &link_inside);
    #[cfg(windows)]
    let _ = std::os::windows::fs::symlink_dir(&outside, &link_inside);

    let loc = RepoLocation::discover(&dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let _ = handle.dispatch(TaskRequest::DiscardTargets {
        targets: vec![stage_target(
            "untracked_dir/",
            StageNodeKind::Untracked,
            FileStatusKind::Untracked,
        )],
    });
    wait_stage_mutation(&mut rx).await;
    assert!(
        !dir.join("untracked_dir").exists(),
        "collapsed untracked directory must be completely removed"
    );
    assert!(
        outside_secret.exists(),
        "external file referenced via symlink must NEVER be deleted"
    );

    // Path traversal outside workdir must be rejected with an error.
    let _ = handle.dispatch(TaskRequest::DiscardTargets {
        targets: vec![stage_target(
            "../outside/keep.txt",
            StageNodeKind::Untracked,
            FileStatusKind::Untracked,
        )],
    });
    let err = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::Error(msg) => Some(msg),
        _ => None,
    })
    .await;
    assert!(err.contains("outside workdir"), "unexpected error: {err}");
    assert!(outside_secret.exists());
}

#[tokio::test]
async fn diff_surfaces_mode_only_permission_change_and_no_newline_at_eof() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    git(dir, &["config", "core.autocrlf", "false"]);

    fs::write(dir.join("script.sh"), "#!/bin/sh\necho hi\n").unwrap();
    fs::write(dir.join("eof.txt"), "hello\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "c1"]);

    // 1. Pure mode change (100644 -> 100755) staged via git update-index (works cross-platform)
    git(dir, &["update-index", "--chmod=+x", "script.sh"]);
    // 2. Remove trailing newline only in worktree
    fs::write(dir.join("eof.txt"), "hello").unwrap();

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let mode_stage_diff = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "script.sh".into(),
            old_path: None,
            side: StageDiffSide::Staged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;
    assert!(mode_stage_diff.hunks.is_empty());
    assert_eq!(
        mode_stage_diff.mode_change,
        Some(FileModeChange {
            old_mode: Some(GIT_MODE_REGULAR),
            new_mode: Some(GIT_MODE_EXECUTABLE),
            is_symlink: false,
        })
    );

    let eof_stage_diff = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "eof.txt".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;
    assert_eq!(eof_stage_diff.hunks.len(), 1);
    assert!(
        eof_stage_diff.hunks[0]
            .hunk
            .lines
            .iter()
            .any(|l| l.kind == DiffLineKind::NoNewline && l.text == NO_NEWLINE_LINE_TEXT),
        "expected NoNewline marker line, got: {:?}",
        eof_stage_diff.hunks[0].hunk.lines
    );

    // Commit both and verify FileDiff (Log view) also carries mode_change and NoNewline!
    git(dir, &["add", "eof.txt"]);
    git(dir, &["commit", "-m", "c2 mode and eof"]);
    let c2 = rev(dir, "HEAD");

    let bundle = fetch_commit_details(
        &handle,
        &mut rx,
        RequestSlotId::LogCommitDetails,
        DetailsKey::single(c2),
    )
    .await;
    let script_change = bundle
        .changes
        .iter()
        .find(|c| c.path == "script.sh")
        .unwrap();
    let mode_file_diff = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(c2),
            path: "script.sh".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        Some((script_change.old_oid, script_change.new_oid)),
    )
    .await;
    assert!(mode_file_diff.hunks.is_empty());
    assert_eq!(
        mode_file_diff.mode_change,
        Some(FileModeChange {
            old_mode: Some(GIT_MODE_REGULAR),
            new_mode: Some(GIT_MODE_EXECUTABLE),
            is_symlink: false,
        })
    );

    let eof_file_diff = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(c2),
            path: "eof.txt".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    assert!(
        eof_file_diff.hunks[0]
            .lines
            .iter()
            .any(|l| l.kind == DiffLineKind::NoNewline && l.text == NO_NEWLINE_LINE_TEXT),
        "Log FileDiff must include NoNewline marker line"
    );
}

#[tokio::test]
async fn stage_status_detects_copies_and_three_doc_diff_resolves_dual_stage_rename() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    git(dir, &["config", "core.autocrlf", "false"]);

    let orig_body = (1..=10)
        .map(|i| format!("original line {i}\n"))
        .collect::<String>();
    let rename_body = (1..=10)
        .map(|i| format!("rename payload {i}\n"))
        .collect::<String>();
    fs::write(dir.join("base.txt"), &orig_body).unwrap();
    fs::write(dir.join("a.txt"), &rename_body).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "initial"]);

    // 1. Copy `base.txt` -> `copy.txt` and stage it
    fs::write(dir.join("copy.txt"), &orig_body).unwrap();
    git(dir, &["add", "copy.txt"]);

    // 2. Dual-stage rename: `a.txt` (HEAD) -> `b.txt` (Staged, slight edit) -> `c.txt` (Local, slight edit)
    git(dir, &["mv", "a.txt", "b.txt"]);
    let staged_body = rename_body.replace("payload 2", "staged 2");
    fs::write(dir.join("b.txt"), &staged_body).unwrap();
    git(dir, &["add", "b.txt"]);
    let local_body = staged_body.replace("payload 8", "local 8");
    fs::remove_file(dir.join("b.txt")).unwrap();
    fs::write(dir.join("c.txt"), &local_body).unwrap();

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let status = fetch_stage_status(&handle, &mut rx, false).await;
    let copy_entry = status
        .staged
        .iter()
        .find(|e| e.path == "copy.txt")
        .expect("copy.txt staged");
    assert_eq!(copy_entry.kind, FileStatusKind::Copied);
    assert_eq!(copy_entry.old_path.as_deref(), Some("base.txt"));

    // Viewing Staged side (`b.txt`, old_path `a.txt`) must resolve Local from `c.txt` too!
    let staged_diff = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "b.txt".into(),
            old_path: Some("a.txt".into()),
            side: StageDiffSide::Staged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;
    assert_eq!(staged_diff.vcs_bytes, rename_body.as_bytes());
    assert_eq!(staged_diff.staged_bytes, staged_body.as_bytes());
    assert_eq!(staged_diff.local_bytes, local_body.as_bytes());

    // Viewing Unstaged side (`c.txt`, old_path `b.txt`) must resolve HEAD from `a.txt` and Staged from `b.txt`!
    let unstaged_diff = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "c.txt".into(),
            old_path: Some("b.txt".into()),
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;
    assert_eq!(unstaged_diff.vcs_bytes, rename_body.as_bytes());
    assert_eq!(unstaged_diff.staged_bytes, staged_body.as_bytes());
    assert_eq!(unstaged_diff.local_bytes, local_body.as_bytes());
}

#[tokio::test]
async fn apply_stage_buffer_runs_git_clean_filter_for_autocrlf() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    git(dir, &["config", "core.autocrlf", "true"]);

    fs::write(dir.join("crlf.txt"), "line1\r\nline2\r\n").unwrap();
    git(dir, &["add", "crlf.txt"]);
    git(dir, &["commit", "-m", "init"]);

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let _ = handle.dispatch(TaskRequest::ApplyStageBuffer {
        path: "crlf.txt".into(),
        new_staged_bytes: b"line1\r\nline2_mod\r\n".to_vec(),
        file_mode: GIT_MODE_REGULAR,
        remove_from_index: false,
    });
    wait_stage_mutation(&mut rx).await;

    let stored = git_output(dir, &["show", ":crlf.txt"]);
    assert!(stored.status.success());
    assert_eq!(
        stored.stdout, b"line1\nline2_mod\n",
        "ApplyStageBuffer must normalize CRLF via git hash-object --path when core.autocrlf=true"
    );
}

#[tokio::test]
async fn diff_whitespace_modes_and_binary_metadata_work_for_commit_and_stage() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);

    fs::write(dir.join("indent.rs"), "fn main() {\n  let x = 1;\n}\n").unwrap();
    let mut bin_v1 = vec![0u8; 12_698];
    bin_v1[0..4].copy_from_slice(&[0x89, b'P', b'N', b'G']);
    fs::write(dir.join("blob.bin"), &bin_v1).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "initial"]);

    // Commit 2: pure indentation/trailing-space change in indent.rs + resized binary blob.bin
    fs::write(
        dir.join("indent.rs"),
        "fn main() {\n    let   x = 1;   \n}\n",
    )
    .unwrap();
    let mut bin_v2 = vec![0xABu8; 15_155];
    bin_v2[0..4].copy_from_slice(&[0x89, b'P', b'N', b'G']);
    bin_v2[10] = 0x00;
    fs::write(dir.join("blob.bin"), &bin_v2).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "ws and binary"]);
    let head_oid = rev(dir, "HEAD");

    // Unstaged working tree changes: spaces removed inside `x=1` + resized binary blob
    fs::write(dir.join("indent.rs"), "fn main() {\n    let x=1;\n}\n").unwrap();
    let mut bin_v3 = vec![0xCDu8; 20_480];
    bin_v3[0..4].copy_from_slice(&[0x89, b'P', b'N', b'G']);
    bin_v3[10] = 0x00;
    fs::write(dir.join("blob.bin"), &bin_v3).unwrap();

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    // 1. Commit FileDiff with Default vs IgnoreChange (-b)
    let diff_default = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(head_oid),
            path: "indent.rs".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    assert!(!diff_default.hunks.is_empty());

    let diff_ignore_change = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(head_oid),
            path: "indent.rs".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::IgnoreChange,
        },
        None,
    )
    .await;
    assert!(
        diff_ignore_change.hunks.is_empty(),
        "pure space-count & trailing-space commit diff should be empty under -b"
    );

    // 2. Commit binary FileDiff populates old/new sizes and OIDs
    let bin_diff = fetch_file_diff(
        &handle,
        &mut rx,
        RequestSlotId::LogFileDiff,
        FileDiffKey {
            details: DetailsKey::single(head_oid),
            path: "blob.bin".into(),
            old_path: None,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
        None,
    )
    .await;
    assert!(bin_diff.is_binary);
    let info = bin_diff.binary.as_ref().expect("binary metadata");
    assert_eq!(info.old_size, Some(12_698));
    assert_eq!(info.new_size, Some(15_155));
    assert!(info.old_oid.is_some());
    assert!(info.new_oid.is_some());
    assert_ne!(info.old_oid, info.new_oid);
    assert_eq!(
        info.size_summary("(none)"),
        "12.4 KiB → 14.8 KiB (+2.4 KiB)"
    );

    // 3. Stage Diff with IgnoreChange vs IgnoreAll (-w) on `let   x = 1;` vs `let x=1;`
    let stage_ws_b = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "indent.rs".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::IgnoreChange,
        },
    )
    .await;
    assert!(!stage_ws_b.hunks.is_empty());

    let stage_ws_w = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "indent.rs".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::IgnoreAll,
        },
    )
    .await;
    assert!(
        stage_ws_w.hunks.is_empty(),
        "removing spaces around `=` should vanish under -w"
    );

    // 4. Stage binary diff populates old/new sizes and hashes worktree blob OID
    let stage_bin = fetch_stage_diff(
        &handle,
        &mut rx,
        StageDiffKey {
            path: "blob.bin".into(),
            old_path: None,
            side: StageDiffSide::Unstaged,
            context: DiffContext::Three,
            whitespace: jbgit_core::WhitespaceMode::Default,
        },
    )
    .await;
    assert!(stage_bin.is_binary);
    let stage_bin_info = stage_bin.binary.as_ref().expect("stage binary metadata");
    assert_eq!(stage_bin_info.old_size, Some(15_155));
    assert_eq!(stage_bin_info.new_size, Some(20_480));
    assert!(stage_bin_info.old_oid.is_some());
    assert!(stage_bin_info.new_oid.is_some());
    assert_ne!(stage_bin_info.old_oid, stage_bin_info.new_oid);
}

#[tokio::test]
async fn commit_template_merge_msg_comment_char_cleanup_and_allow_empty() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    git(dir, &["config", "core.commentChar", ";"]);

    fs::write(
        dir.join(".gitmessage"),
        "; Template header comment\nfeat: template subject\n\n; explain why\n",
    )
    .unwrap();
    git(dir, &["config", "commit.template", ".gitmessage"]);

    fs::write(dir.join("base.txt"), "base\n").unwrap();
    git(dir, &["add", "base.txt"]);

    let loc = RepoLocation::discover(dir).unwrap();
    let precheck = probe_commit_precheck_sync(&loc);
    assert_eq!(precheck.comment_char, ';');
    assert_eq!(
        precheck.commit_template.as_deref(),
        Some("; Template header comment\nfeat: template subject\n\n; explain why")
    );
    assert!(precheck.prepared_message.is_none());

    let (handle, mut rx) = EngineSupervisor::start(loc.clone(), false).unwrap();

    // 1. Fast git2 commit strips custom `;` comment lines while preserving `#` content.
    let res1 = exec_commit(
        &handle,
        &mut rx,
        1,
        CommitRequest {
            message: "; ignore me\nfeat: first commit\n\n# markdown heading kept\n; trailing"
                .into(),
            amend: false,
            signoff: false,
            run_hooks: true,
            allow_empty: false,
            author_override: None,
            stage_all_tracked: false,
            and_push: false,
            ..Default::default()
        },
    )
    .await;
    assert!(res1.success, "commit failed: {res1:?}");
    let head_msg = String::from_utf8_lossy(&git_output(dir, &["log", "-1", "--pretty=%B"]).stdout)
        .trim()
        .to_string();
    assert_eq!(head_msg, "feat: first commit\n\n# markdown heading kept");

    // 2. `--allow-empty` creates a commit with unchanged tree.
    let before_empty = rev(dir, "HEAD");
    let res2 = exec_commit(
        &handle,
        &mut rx,
        2,
        CommitRequest {
            message: "chore: empty trigger\n; comment stripped".into(),
            amend: false,
            signoff: false,
            run_hooks: true,
            allow_empty: true,
            author_override: None,
            stage_all_tracked: false,
            and_push: false,
            ..Default::default()
        },
    )
    .await;
    assert!(res2.success, "allow-empty commit failed: {res2:?}");
    assert_ne!(rev(dir, "HEAD"), before_empty);
    let empty_msg = String::from_utf8_lossy(&git_output(dir, &["log", "-1", "--pretty=%B"]).stdout)
        .trim()
        .to_string();
    assert_eq!(empty_msg, "chore: empty trigger");

    // 3. `git merge --no-commit --no-ff` populates `.git/MERGE_MSG` in precheck,
    //    and CLI commit path applies `--cleanup=strip`.
    git(dir, &["checkout", "-b", "topic"]);
    fs::write(dir.join("topic.txt"), "topic\n").unwrap();
    git(dir, &["add", "topic.txt"]);
    git(dir, &["commit", "-m", "topic work"]);
    git(dir, &["checkout", "main"]);
    fs::write(dir.join("main.txt"), "main\n").unwrap();
    git(dir, &["add", "main.txt"]);
    git(dir, &["commit", "-m", "main work"]);
    git(dir, &["merge", "--no-commit", "--no-ff", "topic"]);

    let precheck_merge = probe_commit_precheck_sync(&loc);
    assert!(
        precheck_merge
            .prepared_message
            .as_deref()
            .is_some_and(|m| m.contains("Merge branch 'topic'")),
        "expected MERGE_MSG in precheck: {precheck_merge:?}"
    );
    let merge_msg = format!(
        "{}\n; cli comment to strip",
        precheck_merge.prepared_message.unwrap()
    );
    let res3 = exec_commit(
        &handle,
        &mut rx,
        3,
        CommitRequest {
            message: merge_msg,
            amend: false,
            signoff: false,
            run_hooks: true,
            allow_empty: false,
            author_override: None,
            stage_all_tracked: false,
            and_push: false,
            ..Default::default()
        },
    )
    .await;
    assert!(res3.success, "merge commit failed: {res3:?}");
    let merged_msg =
        String::from_utf8_lossy(&git_output(dir, &["log", "-1", "--pretty=%B"]).stdout)
            .trim()
            .to_string();
    assert!(merged_msg.contains("Merge branch 'topic'"), "{merged_msg}");
    assert!(!merged_msg.contains("cli comment to strip"), "{merged_msg}");
}

#[tokio::test]
async fn set_identity_op_configures_repo_and_allows_commit() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    fs::write(dir.join("a.txt"), "hello\n").unwrap();
    git(dir, &["add", "a.txt"]);

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc.clone(), false).unwrap();

    let id_out = run_git_op(
        &handle,
        &mut rx,
        jbgit_core::GitOp::SetIdentity {
            name: "Spec13 Identity".into(),
            email: "spec13@example.com".into(),
            global: false,
        },
    )
    .await;
    assert!(id_out.success, "{id_out:?}");

    let precheck = probe_commit_precheck_sync(&loc);
    assert_eq!(precheck.user_name.as_deref(), Some("Spec13 Identity"));
    assert_eq!(precheck.user_email.as_deref(), Some("spec13@example.com"));

    let res = exec_commit(
        &handle,
        &mut rx,
        1,
        CommitRequest {
            message: "feat: committed after SetIdentity".into(),
            amend: false,
            signoff: false,
            run_hooks: true,
            allow_empty: false,
            author_override: None,
            stage_all_tracked: false,
            and_push: false,
            ..Default::default()
        },
    )
    .await;
    assert!(res.success, "{res:?}");
    let author =
        String::from_utf8_lossy(&git_output(dir, &["log", "-1", "--pretty=%an <%ae>"]).stdout)
            .trim()
            .to_string();
    assert_eq!(author, "Spec13 Identity <spec13@example.com>");
}

#[tokio::test]
async fn dirty_worktree_push_rejected_smart_rebase_retry_preserves_changes() {
    use jbgit_core::{GitFailure, GitOp, PushForce, PushTagMode};

    let bare_dir = TempDir::new().unwrap();
    git(bare_dir.path(), &["init", "--bare", "-b", "main"]);

    let clone_a = TempDir::new().unwrap();
    let dir_a = clone_a.path();
    git(dir_a, &["init", "-b", "main"]);
    // Keep the byte-for-byte restore checks independent of the user's checkout settings.
    git(dir_a, &["config", "core.autocrlf", "false"]);
    git(dir_a, &["config", "user.name", "Alice"]);
    git(dir_a, &["config", "user.email", "alice@example.com"]);
    git(
        dir_a,
        &["remote", "add", "origin", bare_dir.path().to_str().unwrap()],
    );
    git(
        dir_a,
        &[
            "config",
            "remote.origin.push",
            "refs/heads/feat/*:refs/heads/team/*",
        ],
    );

    fs::write(dir_a.join("base.txt"), "base\n").unwrap();
    git(dir_a, &["add", "."]);
    git(dir_a, &["commit", "-m", "base"]);
    git(dir_a, &["push", "-u", "origin", "main"]);

    // Clone B pushes a new commit so A's next push will be rejected.
    let clone_b = TempDir::new().unwrap();
    let dir_b = clone_b.path();
    git(dir_b, &["clone", bare_dir.path().to_str().unwrap(), "."]);
    git(dir_b, &["config", "user.name", "Bob"]);
    git(dir_b, &["config", "user.email", "bob@example.com"]);
    fs::write(dir_b.join("remote.txt"), "from bob\n").unwrap();
    git(dir_b, &["add", "."]);
    git(dir_b, &["commit", "-m", "bob remote commit"]);
    git(dir_b, &["push", "origin", "main"]);

    // Clone A commits local work AND leaves dirty tracked + untracked changes in worktree.
    fs::write(dir_a.join("local.txt"), "from alice\n").unwrap();
    git(dir_a, &["add", "."]);
    git(dir_a, &["commit", "-m", "alice local commit"]);
    fs::write(dir_a.join("base.txt"), "dirty tracked edit\n").unwrap();
    fs::write(dir_a.join("scratch.txt"), "dirty untracked file\n").unwrap();

    let loc = RepoLocation::discover(dir_a).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    // Verify snapshot exposes `remote.origin.push` refspecs and outgoing exposes `remote_oid`.
    let snap = fetch_snapshot(&handle, &mut rx).await;
    assert_eq!(
        snap.remote("origin").unwrap().push_refspecs,
        vec!["refs/heads/feat/*:refs/heads/team/*".to_string()]
    );
    let _ = handle.request_outgoing(jbgit_core::OutgoingKey {
        branch: "main".into(),
        remote: "origin".into(),
        remote_branch: "main".into(),
        up_to: None,
    });
    let outgoing = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::OutgoingLoaded { bundle, .. } => Some(bundle),
        _ => None,
    })
    .await;
    assert_eq!(
        outgoing.remote_oid,
        Some(rev(dir_a, "refs/remotes/origin/main"))
    );

    let push_main = GitOp::Push {
        branch: "main".into(),
        remote: "origin".into(),
        remote_branch: "main".into(),
        set_upstream: false,
        force: PushForce::None,
        tags: PushTagMode::None,
        up_to: None,
        no_verify: false,
        expected_remote_oid: None,
    };
    let rejected = run_git_op(&handle, &mut rx, push_main.clone()).await;
    assert!(!rejected.success);
    assert_eq!(rejected.failure, Some(GitFailure::PushRejected));

    // Smart-wrapped Rebase & Retry succeeds even with dirty tracked + untracked worktree!
    let retry = run_git_op(
        &handle,
        &mut rx,
        GitOp::Sequence(vec![
            GitOp::Smart(Box::new(GitOp::Sequence(vec![
                GitOp::Fetch,
                GitOp::Rebase {
                    options: jbgit_core::RebaseOptions::onto("origin/main", None),
                },
            ]))),
            push_main,
        ]),
    )
    .await;
    assert!(
        retry.success,
        "smart rebase & retry must succeed: {retry:?}"
    );
    assert_eq!(rev(bare_dir.path(), "refs/heads/main"), rev(dir_a, "HEAD"));
    assert!(dir_a.join("remote.txt").exists());
    assert_eq!(
        fs::read_to_string(dir_a.join("base.txt")).unwrap(),
        "dirty tracked edit\n"
    );
    assert_eq!(
        fs::read_to_string(dir_a.join("scratch.txt")).unwrap(),
        "dirty untracked file\n"
    );
}

#[test]
fn init_repository_sync_creates_discoverable_repo_in_empty_dir() {
    let tmp = TempDir::new().unwrap();
    let target = tmp.path().join("fresh-project");
    fs::create_dir_all(&target).unwrap();

    let loc = jbgit_engine::init_repository_sync(&target, None).expect("git init should succeed");
    assert!(loc.git_dir.exists(), "expected .git directory to exist");
    let discovered = RepoLocation::discover(&target).expect("discover after init");
    assert_eq!(discovered.workdir, loc.workdir);
}

#[tokio::test]
async fn clone_repository_async_shallow_from_local_bare_repo() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir_all(&src).unwrap();
    git(&src, &["init", "-b", "main"]);
    git(&src, &["config", "user.name", "Tester"]);
    git(&src, &["config", "user.email", "tester@example.com"]);
    fs::write(src.join("a.txt"), "one\n").unwrap();
    git(&src, &["add", "a.txt"]);
    git(&src, &["commit", "-m", "first"]);
    fs::write(src.join("a.txt"), "two\n").unwrap();
    git(&src, &["add", "a.txt"]);
    git(&src, &["commit", "-m", "second"]);

    let bare = tmp.path().join("origin.git");
    git(
        tmp.path(),
        &[
            "clone",
            "--bare",
            src.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );

    // Use a `file://` URL so git honors `--depth 1` on local clones.
    let canon_bare = bare.canonicalize().unwrap_or(bare.clone());
    let bare_url = {
        let raw = canon_bare.to_string_lossy().replace('\\', "/");
        let trimmed = raw.strip_prefix("//?/").unwrap_or(&raw);
        if trimmed.starts_with('/') {
            format!("file://{trimmed}")
        } else {
            format!("file:///{trimmed}")
        }
    };
    let dest = tmp.path().join("shallow-clone");

    let mut progress_lines = Vec::new();
    let cloned_path = jbgit_engine::clone_repository_async(
        jbgit_engine::CloneRequest {
            url: bare_url,
            target_dir: dest.clone(),
            depth: Some(1),
            recurse_submodules: false,
        },
        None,
        None,
        |line| progress_lines.push(line),
    )
    .await
    .expect("shallow clone should succeed");

    assert_eq!(cloned_path, dest);
    assert!(
        !progress_lines.is_empty(),
        "expected streamed clone progress lines"
    );
    let loc = RepoLocation::discover(&dest).expect("cloned repo discoverable");
    assert!(
        loc.git_dir.join("shallow").is_file(),
        "expected shallow marker file in cloned repo"
    );
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    let _ = handle.dispatch(TaskRequest::LoadRepoSnapshot);
    let snap = recv_matching(&mut rx, |e| match e {
        EngineEvent::RepoSnapshotLoaded { snapshot, .. } => Some(snapshot),
        _ => None,
    })
    .await;
    assert!(snap.is_shallow, "snapshot must report is_shallow == true");
    assert_eq!(snap.commits.len(), 1);
}

#[tokio::test]
async fn crlf_precommit_warning_and_fix_autocrlf_workflow() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    git(dir, &["config", "core.autocrlf", "false"]);

    fs::write(dir.join("base.txt"), "init\n").unwrap();
    git(dir, &["add", "base.txt"]);
    git(dir, &["commit", "-m", "initial"]);

    // Configure .gitattributes covering *.auto and *.eol; stage CRLF text, binary, and attributed files.
    fs::write(
        dir.join(".gitattributes"),
        "*.auto text=auto\n*.eol eol=crlf\n",
    )
    .unwrap();
    fs::write(dir.join("win.txt"), b"alpha\r\nbeta\r\n").unwrap();
    fs::write(dir.join("bin.dat"), b"PNG\0\r\ndata\r\n").unwrap();
    fs::write(dir.join("managed.auto"), b"line1\r\nline2\r\n").unwrap();
    fs::write(dir.join("explicit.eol"), b"line1\r\nline2\r\n").unwrap();
    git(
        dir,
        &[
            "add",
            ".gitattributes",
            "win.txt",
            "bin.dat",
            "managed.auto",
            "explicit.eol",
        ],
    );

    let loc = RepoLocation::discover(dir).unwrap();
    let problem = jbgit_engine::detect_crlf_commit_problem_sync(&loc, false)
        .expect("detect crlf")
        .expect("win.txt should trigger CRLF warning");
    assert_eq!(problem.files, vec!["win.txt".to_string()]);

    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    // Step 1: ExecuteCommit with check_crlf=true pauses and emits CommitCrlfWarning.
    let initial_req = jbgit_engine::CommitRequest {
        message: "add windows file".into(),
        check_crlf: true,
        fix_autocrlf: false,
        ..Default::default()
    };
    let _ = handle.dispatch(TaskRequest::ExecuteCommit {
        id: 1,
        request: initial_req.clone(),
    });
    let (warned_req, warned_files) = recv_matching(&mut rx, |e| match e {
        EngineEvent::CommitCrlfWarning { request, files } => Some((request, files)),
        _ => None,
    })
    .await;
    assert_eq!(warned_files, vec!["win.txt".to_string()]);
    assert_eq!(warned_req.message, "add windows file");

    // Add an unstaged working-tree edit to win.txt before Fix & Commit to verify
    // re-normalization updates only the staged index blob without clobbering unstaged worktree edits.
    fs::write(dir.join("win.txt"), b"alpha\r\nbeta\r\nunstaged-tail\r\n").unwrap();

    // Step 2: Re-submit with fix_autocrlf=true, check_crlf=false -> sets core.autocrlf=true,
    // re-normalizes staged CRLF blobs to LF, and commits.
    let mut fixed_req = warned_req;
    fixed_req.check_crlf = false;
    fixed_req.fix_autocrlf = true;
    let _ = handle.dispatch(TaskRequest::ExecuteCommit {
        id: 2,
        request: fixed_req,
    });
    let commit_res = recv_matching(&mut rx, |e| match e {
        EngineEvent::CommitCompleted(res) => Some(res),
        _ => None,
    })
    .await;
    assert!(
        commit_res.success,
        "expected commit to succeed: {commit_res:?}"
    );

    let autocrlf_out = git_output(dir, &["config", "--local", "--get", "core.autocrlf"]);
    assert!(autocrlf_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&autocrlf_out.stdout).trim(),
        "true",
        "Fix & Commit must set core.autocrlf = true"
    );

    let head_blob = git_output(dir, &["show", "HEAD:win.txt"]);
    assert!(head_blob.status.success());
    assert_eq!(
        head_blob.stdout, b"alpha\nbeta\n",
        "Fix & Commit must normalize already-staged CRLF index blob to LF without pulling unstaged worktree edits"
    );
    assert_eq!(
        fs::read(dir.join("win.txt")).unwrap(),
        b"alpha\r\nbeta\r\nunstaged-tail\r\n",
        "unstaged worktree edit must stay intact"
    );
}

#[tokio::test]
async fn apply_patch_depth_options_strip_directory_partial_include_and_reverse() {
    use jbgit_core::{ApplyMode, ApplyOptions, GitOp, PatchCheckKey, PatchInput};

    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    fs::create_dir_all(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/a.txt"), "one\ntwo\n").unwrap();
    fs::write(dir.join("sub/b.txt"), "alpha\nbeta\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "init"]);

    // Build a patch with extra leading prefix `a/prefix/a.txt` & `a/prefix/b.txt`
    // (no Git index headers to also exercise `--3way` fallback detection).
    let patch_dir = TempDir::new().unwrap();
    let patch_path = patch_dir.path().join("prefixed.patch");
    let raw_patch = "\
--- a/prefix/a.txt
+++ b/prefix/a.txt
@@ -1,2 +1,2 @@
 one
-two
+TWO
--- a/prefix/b.txt
+++ b/prefix/b.txt
@@ -1,2 +1,2 @@
 alpha
-beta
+BETA
";
    fs::write(&patch_path, raw_patch).unwrap();

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    let source = PatchInput::File(patch_path.clone());

    // Preflight with `-p2 --directory=sub --include=sub/a.txt`:
    // applies cleanly and only touches `sub/a.txt`.
    let partial_opts = ApplyOptions {
        mode: ApplyMode::WorkingTree,
        reverse: false,
        strip: Some(2),
        directory: Some("sub".into()),
        include_paths: vec!["sub/a.txt".into()],
    };
    let check = check_patch(
        &handle,
        &mut rx,
        PatchCheckKey::new(source.clone(), partial_opts.clone()),
    )
    .await;
    assert!(check.applies(), "{check:?}");
    assert!(!check.has_index_headers);
    assert_eq!(check.files.len(), 1);
    assert_eq!(check.files[0].path, "sub/a.txt");
    assert_eq!(check.sections.len(), 2);
    assert_eq!(check.sections[0].path, "sub/a.txt");
    assert_eq!(check.sections[1].path, "sub/b.txt");

    // Apply ONLY `sub/a.txt`; `sub/b.txt` must remain untouched.
    let applied = run_git_op(
        &handle,
        &mut rx,
        GitOp::ApplyPatch {
            source: source.clone(),
            options: partial_opts.clone(),
        },
    )
    .await;
    assert!(applied.success, "{applied:?}");
    assert_eq!(worktree_text(dir, "sub/a.txt"), "one\nTWO\n");
    assert_eq!(worktree_text(dir, "sub/b.txt"), "alpha\nbeta\n");

    // Reverse-apply (`-R`) with the same strip/directory/include reverts `sub/a.txt`.
    let rev_opts = ApplyOptions {
        reverse: true,
        ..partial_opts
    };
    let rev_check = check_patch(
        &handle,
        &mut rx,
        PatchCheckKey::new(source.clone(), rev_opts.clone()),
    )
    .await;
    assert!(rev_check.applies(), "{rev_check:?}");
    let reverted = run_git_op(
        &handle,
        &mut rx,
        GitOp::ApplyPatch {
            source: source.clone(),
            options: rev_opts,
        },
    )
    .await;
    assert!(reverted.success, "{reverted:?}");
    assert_eq!(worktree_text(dir, "sub/a.txt"), "one\ntwo\n");

    // Plain unified patch (no `index` headers) failing under `--3way` triggers fallback hint.
    let bad_3way = check_patch(
        &handle,
        &mut rx,
        PatchCheckKey::new(source, ApplyOptions::with_mode(ApplyMode::ThreeWay)),
    )
    .await;
    assert!(!bad_3way.applies());
    assert!(bad_3way.needs_three_way_index_fallback());
}

#[tokio::test]
async fn create_patch_mixed_stage_untracked_and_tree_browser_index_export_dir_compare_restore() {
    use jbgit_core::{
        ApplyMode, ApplyOptions, DetailsKey, GitOp, PatchInput, PatchSource, RequestSlotId,
    };

    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    fs::create_dir_all(dir.join("deep/nested")).unwrap();
    fs::create_dir_all(dir.join("other")).unwrap();
    fs::write(dir.join("staged.txt"), "s1\n").unwrap();
    fs::write(dir.join("unstaged.txt"), "u1\n").unwrap();
    fs::write(dir.join("both.txt"), "b1\n").unwrap();
    fs::write(dir.join("deep/nested/file.rs"), "fn v1() {}\n").unwrap();
    fs::write(dir.join("other/side.txt"), "side1\n").unwrap();
    fs::write(dir.join("deep/bin.dat"), b"\x00\x01\x02\x03BIN").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "v1"]);
    let v1_oid: jbgit_core::Oid =
        String::from_utf8_lossy(&git_output(dir, &["rev-parse", "HEAD"]).stdout)
            .trim()
            .parse()
            .unwrap();

    // Create mixed stage changes: staged + unstaged + dual (staged+unstaged) + untracked.
    fs::write(dir.join("staged.txt"), "s2-staged\n").unwrap();
    git(dir, &["add", "staged.txt"]);
    fs::write(dir.join("unstaged.txt"), "u2-work\n").unwrap();
    fs::write(dir.join("both.txt"), "b2-staged\n").unwrap();
    git(dir, &["add", "both.txt"]);
    fs::write(dir.join("both.txt"), "b3-work\n").unwrap();
    fs::write(dir.join("brand_new.txt"), "hello\nworld\n").unwrap();

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    // Export mixed Stage patch to an external file outside the repo.
    let out_dir = TempDir::new().unwrap();
    let out_patch = out_dir.path().join("mixed.patch");
    let created = run_git_op(
        &handle,
        &mut rx,
        GitOp::CreatePatchFile {
            source: PatchSource::StagePaths {
                staged: vec!["staged.txt".into(), "both.txt".into()],
                unstaged: vec!["unstaged.txt".into(), "both.txt".into()],
                untracked: vec!["brand_new.txt".into()],
            },
            output: out_patch.clone(),
            reverse: false,
        },
    )
    .await;
    assert!(created.success, "{created:?}");
    assert!(out_patch.is_file());

    // Clean worktree & re-apply the generated patch -> all 4 files match!
    git(dir, &["reset", "--hard", "HEAD"]);
    fs::remove_file(dir.join("brand_new.txt")).unwrap();
    let applied = run_git_op(
        &handle,
        &mut rx,
        GitOp::ApplyPatch {
            source: PatchInput::File(out_patch),
            options: ApplyOptions::with_mode(ApplyMode::WorkingTree),
        },
    )
    .await;
    assert!(applied.success, "{applied:?}");
    assert_eq!(worktree_text(dir, "staged.txt"), "s2-staged\n");
    assert_eq!(worktree_text(dir, "unstaged.txt"), "u2-work\n");
    assert_eq!(worktree_text(dir, "both.txt"), "b3-work\n");
    assert_eq!(worktree_text(dir, "brand_new.txt"), "hello\nworld\n");

    // Reset clean for Tree Browser index, export, dir-scoped compare, and RestorePaths tests.
    git(dir, &["reset", "--hard", "HEAD"]);
    fs::remove_file(dir.join("brand_new.txt")).unwrap();

    // 1. LoadTreeIndex lists deeply nested paths.
    let idx_ep = handle.request_tree_index(v1_oid);
    let paths = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::TreeIndexLoaded { oid, paths, epoch } if epoch == idx_ep && oid == v1_oid => {
            Some(paths)
        }
        _ => None,
    })
    .await;
    assert!(
        paths.iter().any(|p| p == "deep/nested/file.rs"),
        "{paths:?}"
    );

    // 2. ExportTreeBlob writes raw binary bytes intact to external destination.
    let exported_bin = out_dir.path().join("exported.dat");
    handle.request_export_tree_blob(v1_oid, "deep/bin.dat".into(), exported_bin.clone());
    let export_res = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::TreeBlobExported { dest, result, .. } if dest == exported_bin => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(export_res, Ok(7));
    assert_eq!(fs::read(&exported_bin).unwrap(), b"\x00\x01\x02\x03BIN");

    // 3. Directory-scoped CompareWithLocal only returns changes under `deep/`.
    fs::write(dir.join("deep/nested/file.rs"), "fn v2_local() {}\n").unwrap();
    fs::write(dir.join("other/side.txt"), "side2_local\n").unwrap();
    let cmp_ep = handle.request_commit_details(
        RequestSlotId::LogCommitDetails,
        DetailsKey::compare_with_local_path(v1_oid, Some("deep".into())),
    );
    let cmp_bundle = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::CommitDetailsLoaded { bundle, epoch, .. } if epoch == cmp_ep => Some(bundle),
        _ => None,
    })
    .await;
    let cmp_paths: Vec<&str> = cmp_bundle.changes.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(cmp_paths, vec!["deep/nested/file.rs"]);

    // 4. RestorePaths `--worktree` restores working tree WITHOUT clobbering staged index.
    git(dir, &["add", "deep/nested/file.rs"]);
    let restore_wt = run_git_op(
        &handle,
        &mut rx,
        GitOp::RestorePaths {
            rev: v1_oid.to_string(),
            paths: vec!["deep/nested/file.rs".into()],
            staged: false,
            worktree: true,
        },
    )
    .await;
    assert!(restore_wt.success, "{restore_wt:?}");
    assert_eq!(worktree_text(dir, "deep/nested/file.rs"), "fn v1() {}\n");
    let index_after_wt =
        String::from_utf8_lossy(&git_output(dir, &["show", ":deep/nested/file.rs"]).stdout)
            .replace("\r\n", "\n");
    assert_eq!(
        index_after_wt, "fn v2_local() {}\n",
        "--worktree restore must keep staged changes intact"
    );

    // `--staged --worktree` updates both working tree and index.
    let restore_both = run_git_op(
        &handle,
        &mut rx,
        GitOp::RestorePaths {
            rev: v1_oid.to_string(),
            paths: vec!["deep/nested/file.rs".into()],
            staged: true,
            worktree: true,
        },
    )
    .await;
    assert!(restore_both.success, "{restore_both:?}");
    let index_after_both =
        String::from_utf8_lossy(&git_output(dir, &["show", ":deep/nested/file.rs"]).stdout)
            .replace("\r\n", "\n");
    assert_eq!(index_after_both, "fn v1() {}\n");
}

#[tokio::test]
async fn file_history_branch_scopes_pagination_and_blame_move_and_commit_date() {
    use jbgit_core::{HistoryBranchScope, MoveDetection};
    use std::collections::HashSet;

    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    git(dir, &["config", "core.autocrlf", "false"]);

    // Commit 1 on main with distinct author vs committer timestamps
    fs::write(dir.join("shared.txt"), "alpha\nbeta\ngamma\n").unwrap();
    git(dir, &["add", "shared.txt"]);
    let status = std::process::Command::new("git")
        .current_dir(dir)
        .env("GIT_AUTHOR_DATE", "1700000000 +0000")
        .env("GIT_COMMITTER_DATE", "1700100000 +0000")
        .args(["commit", "-m", "c1: base"])
        .status()
        .unwrap();
    assert!(status.success());

    // Branch `feature` modifies shared.txt
    git(dir, &["checkout", "-b", "feature"]);
    fs::write(dir.join("shared.txt"), "alpha\nbeta\ngamma\nfeature_line\n").unwrap();
    git(dir, &["add", "shared.txt"]);
    git(dir, &["commit", "-m", "feat: touch shared.txt"]);

    // Back to main: add 5 more commits touching shared.txt so pagination > limit is testable
    git(dir, &["checkout", "main"]);
    for i in 2..=6 {
        fs::write(
            dir.join("shared.txt"),
            format!("alpha\nbeta\ngamma\nmain_v{i}\n"),
        )
        .unwrap();
        git(dir, &["add", "shared.txt"]);
        git(dir, &["commit", "-m", &format!("main: edit {i}")]);
    }

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    // 1. AllBranches with follow_renames=true must NOT fail (git rejects --all --follow)
    //    and must include both `feat: touch shared.txt` and `main: edit 6`.
    let mut all_key = FileHistoryKey::new("shared.txt", None, true, None);
    all_key.scope = HistoryBranchScope::AllBranches;
    let all_hist = fetch_file_history(&handle, &mut rx, all_key).await;
    let all_summaries: Vec<&str> = all_hist
        .entries
        .iter()
        .map(|e| e.summary.as_str())
        .collect();
    assert!(
        all_summaries.contains(&"feat: touch shared.txt"),
        "AllBranches must include feature commit; got {all_summaries:?}"
    );
    assert!(
        all_summaries.contains(&"main: edit 6"),
        "AllBranches must include main commits; got {all_summaries:?}"
    );
    assert_eq!(all_hist.entries.len(), 7);

    // 2. Branch("feature") scope returns only feature's ancestry (c1 + feat)
    let mut feat_key = FileHistoryKey::new("shared.txt", None, true, None);
    feat_key.scope = HistoryBranchScope::Branch("feature".into());
    let feat_hist = fetch_file_history(&handle, &mut rx, feat_key).await;
    let feat_summaries: Vec<&str> = feat_hist
        .entries
        .iter()
        .map(|e| e.summary.as_str())
        .collect();
    assert_eq!(feat_summaries, vec!["feat: touch shared.txt", "c1: base"]);

    // 3. Pagination: limit=3 truncates at 3; increasing limit=10 loads all 6 on main without duplicates
    let mut page1_key = FileHistoryKey::new("shared.txt", None, true, None);
    page1_key.limit = 3;
    let page1 = fetch_file_history(&handle, &mut rx, page1_key).await;
    assert_eq!(page1.entries.len(), 3);
    assert!(page1.truncated);

    let mut page2_key = FileHistoryKey::new("shared.txt", None, true, None);
    page2_key.limit = 10;
    let page2 = fetch_file_history(&handle, &mut rx, page2_key).await;
    assert_eq!(page2.entries.len(), 6);
    assert!(!page2.truncated);
    let unique_oids: HashSet<Oid> = page2.entries.iter().map(|e| e.oid).collect();
    assert_eq!(
        unique_oids.len(),
        6,
        "pagination must never duplicate commits"
    );

    // 4. Blame parses distinct committer_time vs author.time and runs with MoveDetection::WithinFile (-M)
    let blame = fetch_blame(
        &handle,
        &mut rx,
        BlameKey {
            path: "shared.txt".into(),
            rev: None,
            options: BlameOptions {
                ignore_whitespace: false,
                move_detection: MoveDetection::WithinFile,
                prefer_commit_date: true,
            },
        },
    )
    .await
    .expect("blame with WithinFile (-M)");
    let c1_oid = blame.lines[0].oid;
    let c1_commit = &blame.commits[&c1_oid];
    assert_eq!(c1_commit.author.time, 1_700_000_000);
    assert_eq!(c1_commit.committer_time, 1_700_100_000);
    assert_eq!(c1_commit.effective_time(false), 1_700_000_000);
    assert_eq!(c1_commit.effective_time(true), 1_700_100_000);
}

#[tokio::test]
async fn bisect_five_commits_locates_culprit_and_resets() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "tester@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);

    // 5 linear commits: c1 (good), c2 (good), c3 (culprit introduces "BUG"), c4 (bad), c5 (bad)
    let mut oids = Vec::new();
    for i in 1..=5 {
        let content = if i >= 3 {
            format!("v{i} BUG\n")
        } else {
            format!("v{i} OK\n")
        };
        fs::write(dir.join("app.txt"), content).unwrap();
        git(dir, &["add", "app.txt"]);
        git(dir, &["commit", "-m", &format!("commit {i}")]);
        oids.push(rev(dir, "HEAD"));
    }
    let c1 = oids[0];
    let c3_culprit = oids[2];
    let c5 = oids[4];

    let loc = RepoLocation::discover(dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let start = run_git_op(
        &handle,
        &mut rx,
        jbgit_core::GitOp::BisectStart {
            bad: Some(c5.to_string()),
            good: vec![c1.to_string()],
        },
    )
    .await;
    assert!(start.success, "bisect start failed: {start:?}");

    let snap = fetch_snapshot(&handle, &mut rx).await;
    assert_eq!(snap.state, RepositoryState::Bisect);
    let info = snap.bisect.as_ref().expect("bisect info must be populated");
    assert!(
        info.remaining_revisions.is_some_and(|r| r >= 1),
        "expected remaining_revisions >= 1, got {info:?}"
    );
    assert!(info.remaining_steps.is_some(), "expected remaining_steps");

    for _ in 0..6 {
        let current = fs::read_to_string(dir.join("app.txt")).unwrap();
        let is_good = !current.contains("BUG");
        let step = run_git_op(
            &handle,
            &mut rx,
            jbgit_core::GitOp::BisectMark {
                good: is_good,
                rev: None,
            },
        )
        .await;
        assert!(step.success, "bisect mark failed: {step:?}");
        let log_out =
            String::from_utf8_lossy(&git_output(dir, &["bisect", "log"]).stdout).to_string();
        if log_out.contains("first bad commit") || log_out.contains("first 'bad' commit") {
            assert!(
                log_out.contains(&c3_culprit.to_string()),
                "expected culprit {c3_culprit} in bisect log:\n{log_out}"
            );
            break;
        }
    }
    let final_log =
        String::from_utf8_lossy(&git_output(dir, &["bisect", "log"]).stdout).to_string();
    assert!(
        final_log.contains(&format!("first bad commit: [{c3_culprit}]"))
            || final_log.contains(&format!("first 'bad' commit: [{c3_culprit}]")),
        "bisect must identify commit 3 ({c3_culprit}) as first bad commit:\n{final_log}"
    );

    let reset = run_git_op(&handle, &mut rx, jbgit_core::GitOp::BisectReset).await;
    assert!(reset.success, "bisect reset failed: {reset:?}");
    let after = fetch_snapshot(&handle, &mut rx).await;
    assert_eq!(after.state, RepositoryState::Clean);
    assert!(after.bisect.is_none());
    assert_eq!(after.head_branch.as_deref(), Some("main"));
    assert_eq!(after.head_oid, Some(c5));
}

#[tokio::test]
async fn submodule_gitlink_stage_unstage_discard_and_commit_update() {
    let tmp = TempDir::new().unwrap();
    let sub_origin = tmp.path().join("sub-origin");
    let main_dir = tmp.path().join("main");
    fs::create_dir_all(&sub_origin).unwrap();
    fs::create_dir_all(&main_dir).unwrap();

    git(&sub_origin, &["init", "-b", "main"]);
    git(&sub_origin, &["config", "user.name", "Tester"]);
    git(&sub_origin, &["config", "user.email", "tester@example.com"]);
    git(&sub_origin, &["config", "commit.gpgsign", "false"]);
    fs::write(sub_origin.join("lib.txt"), "v1\n").unwrap();
    git(&sub_origin, &["add", "."]);
    git(&sub_origin, &["commit", "-m", "sub v1"]);
    let sub_v1 = rev(&sub_origin, "HEAD");

    git(&main_dir, &["init", "-b", "main"]);
    git(&main_dir, &["config", "user.name", "Tester"]);
    git(&main_dir, &["config", "user.email", "tester@example.com"]);
    git(&main_dir, &["config", "commit.gpgsign", "false"]);
    fs::write(main_dir.join("README.md"), "root\n").unwrap();
    git(&main_dir, &["add", "."]);
    git(&main_dir, &["commit", "-m", "root init"]);

    git(
        &main_dir,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            sub_origin.to_str().unwrap(),
            "deps/sub",
        ],
    );
    git(&main_dir, &["commit", "-m", "add submodule"]);

    // Advance submodule HEAD to a new commit.
    let sub_work = main_dir.join("deps/sub");
    git(&sub_work, &["config", "user.name", "Tester"]);
    git(&sub_work, &["config", "user.email", "tester@example.com"]);
    git(&sub_work, &["config", "commit.gpgsign", "false"]);
    fs::write(sub_work.join("lib.txt"), "v2\n").unwrap();
    git(&sub_work, &["add", "lib.txt"]);
    git(&sub_work, &["commit", "-m", "sub v2"]);
    let sub_v2 = rev(&sub_work, "HEAD");
    assert_ne!(sub_v1, sub_v2);

    let loc = RepoLocation::discover(&main_dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    // 1. Stage submodule gitlink -> index records sub_v2.
    let _ = handle.dispatch(TaskRequest::StageTargets {
        targets: vec![stage_target(
            "deps/sub",
            StageNodeKind::Unstaged,
            FileStatusKind::Modified,
        )],
    });
    wait_stage_mutation(&mut rx).await;
    let idx_staged = String::from_utf8_lossy(
        &git_output(&main_dir, &["ls-files", "--stage", "deps/sub"]).stdout,
    )
    .to_string();
    assert!(idx_staged.contains(&sub_v2.to_string()), "{idx_staged}");

    // 2. Unstage submodule gitlink -> index reverts to sub_v1.
    let _ = handle.dispatch(TaskRequest::UnstageTargets {
        targets: vec![stage_target(
            "deps/sub",
            StageNodeKind::Staged,
            FileStatusKind::Modified,
        )],
    });
    wait_stage_mutation(&mut rx).await;
    let idx_unstaged = String::from_utf8_lossy(
        &git_output(&main_dir, &["ls-files", "--stage", "deps/sub"]).stdout,
    )
    .to_string();
    assert!(idx_unstaged.contains(&sub_v1.to_string()), "{idx_unstaged}");

    // 3. Discard submodule gitlink change -> submodule HEAD returns to sub_v1.
    let _ = handle.dispatch(TaskRequest::DiscardTargets {
        targets: vec![stage_target(
            "deps/sub",
            StageNodeKind::Unstaged,
            FileStatusKind::Modified,
        )],
    });
    wait_stage_mutation(&mut rx).await;
    assert_eq!(rev(&sub_work, "HEAD"), sub_v1);

    // 4. Advance submodule again, stage gitlink, and commit pointer update.
    git(&sub_work, &["checkout", &sub_v2.to_string()]);
    let _ = handle.dispatch(TaskRequest::StageTargets {
        targets: vec![stage_target(
            "deps/sub",
            StageNodeKind::Unstaged,
            FileStatusKind::Modified,
        )],
    });
    wait_stage_mutation(&mut rx).await;

    let commit_out = exec_commit(
        &handle,
        &mut rx,
        1,
        CommitRequest {
            message: "chore: bump deps/sub".into(),
            run_hooks: false,
            ..Default::default()
        },
    )
    .await;
    assert!(commit_out.success, "commit failed: {commit_out:?}");

    let head_tree =
        String::from_utf8_lossy(&git_output(&main_dir, &["ls-tree", "HEAD", "deps/sub"]).stdout)
            .to_string();
    assert!(
        head_tree.contains(&sub_v2.to_string()),
        "HEAD must point to updated submodule commit {sub_v2}, got: {head_tree}"
    );
}

#[tokio::test]
async fn worktree_add_copies_worktreeinclude_ignored_files() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let dir = root.join("repo");
    fs::create_dir_all(&dir).unwrap();

    git(&dir, &["init", "-b", "main"]);
    git(&dir, &["config", "user.name", "Tester"]);
    git(&dir, &["config", "user.email", "tester@example.com"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);

    fs::write(
        dir.join(".gitignore"),
        ".env\n.env.local\nsecrets/\nignored.log\n",
    )
    .unwrap();
    fs::write(
        dir.join(".worktreeinclude"),
        "# Copy local env & secrets into new worktrees\n.env\nsecrets/\n!secrets/skip.txt\n",
    )
    .unwrap();
    fs::write(dir.join("README.md"), "hello\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-m", "init"]);

    // Ignored local files in main worktree
    fs::write(dir.join(".env"), "API_KEY=local-dev\n").unwrap();
    fs::write(dir.join("ignored.log"), "do not copy\n").unwrap();
    fs::create_dir_all(dir.join("secrets")).unwrap();
    fs::write(dir.join("secrets/token.txt"), "tok123\n").unwrap();
    fs::write(dir.join("secrets/skip.txt"), "excluded\n").unwrap();

    let loc = RepoLocation::discover(&dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();

    let wt_dir = root.join("repo-feat");
    let added = run_git_op(
        &handle,
        &mut rx,
        jbgit_core::GitOp::AddWorktree {
            path: wt_dir.clone(),
            branch: jbgit_core::WorktreeBranch::New {
                name: "feat".into(),
                start: "main".into(),
            },
            force: false,
        },
    )
    .await;
    assert!(added.success, "AddWorktree failed: {added:?}");

    assert_eq!(
        fs::read_to_string(wt_dir.join(".env")).unwrap(),
        "API_KEY=local-dev\n"
    );
    assert_eq!(
        fs::read_to_string(wt_dir.join("secrets/token.txt")).unwrap(),
        "tok123\n"
    );
    assert!(
        !wt_dir.join("secrets/skip.txt").exists(),
        "negated .worktreeinclude pattern must not be copied"
    );
    assert!(
        !wt_dir.join("ignored.log").exists(),
        "unmatched ignored file must not be copied"
    );
}

#[tokio::test]
async fn stage_status_reports_new_path_for_staged_unstaged_and_dual_renames() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().to_path_buf();
    git(&dir, &["init", "-b", "main"]);
    git(&dir, &["config", "user.name", "Test"]);
    git(&dir, &["config", "user.email", "test@example.com"]);

    // Use enough distinct content so libgit2 rename detection confidently tracks renames.
    let body = (0..30)
        .map(|i| format!("line {i}: rename tracking payload for stage_status regression\n"))
        .collect::<String>();
    fs::write(dir.join("a.txt"), &body).unwrap();
    git(&dir, &["add", "a.txt"]);
    git(&dir, &["commit", "-m", "init"]);

    // Dual-stage rename: HEAD `a.txt` -> staged `b.txt` -> worktree `c.txt`.
    git(&dir, &["mv", "a.txt", "b.txt"]);
    fs::rename(dir.join("b.txt"), dir.join("c.txt")).unwrap();

    let loc = RepoLocation::discover(&dir).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    handle.request_stage_status(false);
    let status = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::StageStatusLoaded { status, .. } => Some(status),
        _ => None,
    })
    .await;

    let staged_entry = status
        .staged
        .iter()
        .find(|e| e.kind == jbgit_core::FileStatusKind::Renamed)
        .expect("expected staged rename a.txt -> b.txt");
    assert_eq!(staged_entry.path, "b.txt");
    assert_eq!(staged_entry.old_path.as_deref(), Some("a.txt"));

    let unstaged_entry = status
        .unstaged
        .iter()
        .find(|e| e.kind == jbgit_core::FileStatusKind::Renamed)
        .expect("expected unstaged rename b.txt -> c.txt");
    assert_eq!(unstaged_entry.path, "c.txt");
    assert_eq!(unstaged_entry.old_path.as_deref(), Some("b.txt"));
}

#[tokio::test]
async fn clone_repository_async_does_not_double_relative_subdir_paths() {
    let tmp = TempDir::new().unwrap();
    let origin = tmp.path().join("origin");
    fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-b", "main"]);
    git(&origin, &["config", "user.name", "Test"]);
    git(&origin, &["config", "user.email", "test@example.com"]);
    fs::write(origin.join("hello.txt"), "hi\n").unwrap();
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-m", "init"]);

    // Use a nested target path; clone_repository_async must resolve it once without
    // doubling `sub/myrepo` into `sub/sub/myrepo`.
    let rel_parent = tmp.path().join("nested_dest");
    let target = rel_parent.join("cloned_repo");
    let req = jbgit_engine::CloneRequest {
        url: origin.display().to_string(),
        target_dir: target.clone(),
        depth: None,
        recurse_submodules: false,
    };
    let res = jbgit_engine::clone_repository_async(req, None, None, |_| {}).await;
    let out = res.expect("clone should succeed");
    assert!(
        out.join("hello.txt").is_file(),
        "cloned worktree missing at {out:?}"
    );
    assert!(
        !out.join("cloned_repo").exists(),
        "target path must not be doubled"
    );
}

#[tokio::test]
async fn unstage_rename_and_directory_preserves_unselected_conflict_and_index_flags() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    for path in ["old", "conflict", "skip", "assume", "partial"] {
        fs::write(dir.join(path), path).unwrap();
    }
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "base"]);
    git(dir, &["checkout", "-b", "other"]);
    fs::write(dir.join("conflict"), "other").unwrap();
    git(dir, &["commit", "-am", "other"]);
    git(dir, &["checkout", "main"]);
    fs::write(dir.join("conflict"), "ours").unwrap();
    git(dir, &["commit", "-am", "ours"]);
    assert!(!git_output(dir, &["merge", "other"]).status.success());
    git(dir, &["update-index", "--skip-worktree", "skip"]);
    git(dir, &["update-index", "--assume-unchanged", "assume"]);
    fs::create_dir(dir.join("new")).unwrap();
    git(dir, &["mv", "old", "new/name"]);
    fs::write(dir.join("partial"), "stage").unwrap();
    git(dir, &["add", "--", "partial"]);
    fs::write(dir.join("partial"), "local").unwrap();
    let args = [
        "ls-files", "-v", "--stage", "--", "conflict", "skip", "assume", "partial",
    ];
    let before = git_lines_sorted(dir, &args);
    assert_eq!(before.len(), 6);
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    let _ = handle.dispatch(TaskRequest::UnstageTargets {
        targets: vec![
            stage_target("new/", StageNodeKind::Staged, FileStatusKind::Added),
            StageTarget {
                old_path: Some("old".into()),
                ..stage_target("new/name", StageNodeKind::Staged, FileStatusKind::Renamed)
            },
        ],
    });
    wait_stage_mutation(&mut rx).await;
    assert_eq!(git_output(dir, &["show", ":old"]).stdout, b"old");
    assert!(git_lines_sorted(dir, &["ls-files", "--", "new"]).is_empty());
    assert_eq!(git_lines_sorted(dir, &args), before);
    assert_eq!(fs::read(dir.join("partial")).unwrap(), b"local");
}

#[tokio::test]
async fn failed_filter_after_plain_file_staging_refreshes_even_without_a_watcher() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "filter.reject.clean", "false"]);
    git(dir, &["config", "filter.reject.required", "true"]);
    fs::write(dir.join(".gitattributes"), "secret filter=reject\n").unwrap();
    fs::write(dir.join("plain"), "keep").unwrap();
    fs::write(dir.join("secret"), "private").unwrap();
    let (handle, mut rx) =
        EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
    let _ = handle.dispatch(TaskRequest::StageTargets {
        targets: ["plain", "secret"]
            .map(|path| stage_target(path, StageNodeKind::Untracked, FileStatusKind::Added))
            .to_vec(),
    });
    let mut refreshed = false;
    let error = recv_matching(&mut rx, |ev| match ev {
        EngineEvent::Error(e) => Some(e),
        EngineEvent::ExternalFsChanged(scope) => {
            refreshed |= scope.needs_stage_refresh();
            None
        }
        _ => None,
    })
    .await;
    assert!(error.contains("secret"), "{error}");
    assert_eq!(git_output(dir, &["show", ":plain"]).stdout, b"keep");
    assert!(!git_output(dir, &["show", ":secret"]).status.success());
    if !refreshed {
        tokio::time::timeout(Duration::from_secs(3), wait_stage_mutation(&mut rx))
            .await
            .expect("partially staged index needs a refresh even without a watcher");
    }
}

#[tokio::test]
async fn offline_crlf_fix_refuses_external_conversions_and_preserves_staging() {
    const CHILD: &str = "JBGIT_TEST_CRLF_OFFLINE";
    if std::env::var_os(CHILD).is_none() {
        // Isolate PATH and the engine's process-wide Git cache. The first
        // candidate cannot run, even on hosts with a standard Git install.
        let bin = TempDir::new().unwrap();
        fs::write(
            bin.path()
                .join(if cfg!(windows) { "git.exe" } else { "git" }),
            b"",
        )
        .unwrap();
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "offline_crlf_fix_refuses_external_conversions_and_preserves_staging",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("PATH", bin.path())
            .output()
            .unwrap();
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{out:?}"
        );
        return;
    }
    for attr in [
        "",
        "filter=required",
        "working-tree-encoding=UTF-16LE",
        "filter=lfs",
    ] {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        let repo = git2::Repository::init(dir).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "test@example.com").unwrap();
        cfg.set_bool("core.autocrlf", false).unwrap();
        cfg.set_bool("commit.gpgsign", false).unwrap();
        cfg.set_bool("filter.required.required", true).unwrap();
        cfg.set_str("filter.required.clean", "false").unwrap();
        drop(cfg);
        fs::write(dir.join("candidate"), b"stage\r\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("candidate")).unwrap();
        index.write().unwrap();
        let original = fs::read(repo.path().join("index")).unwrap();
        fs::write(dir.join("candidate"), b"local\r\n").unwrap();
        if !attr.is_empty() {
            fs::create_dir_all(repo.path().join("info")).unwrap();
            fs::write(
                repo.path().join("info/attributes"),
                format!("candidate {attr}\n"),
            )
            .unwrap();
        }
        let (handle, mut rx) =
            EngineSupervisor::start(RepoLocation::discover(dir).unwrap(), false).unwrap();
        assert!(handle.git_info().is_none());
        let _ = handle.dispatch(TaskRequest::ExecuteCommit {
            id: 1,
            request: CommitRequest {
                message: "test".into(),
                fix_autocrlf: true,
                ..Default::default()
            },
        });
        let out = recv_matching(&mut rx, |ev| match ev {
            EngineEvent::CommitCompleted(out) => Some(out),
            _ => None,
        })
        .await;
        if attr.is_empty() {
            assert!(out.success, "{out:?}");
            let tree = repo.head().unwrap().peel_to_tree().unwrap();
            let id = tree.get_name("candidate").unwrap().id();
            assert_eq!(repo.find_blob(id).unwrap().content(), b"stage\n");
        } else {
            assert!(!out.success, "{attr}: {out:?}");
            assert!(
                out.error_output
                    .as_deref()
                    .is_some_and(|msg| msg.contains("candidate")),
                "{out:?}"
            );
            assert!(repo.head().is_err());
            assert_eq!(fs::read(repo.path().join("index")).unwrap(), original);
        }
        assert_eq!(fs::read(dir.join("candidate")).unwrap(), b"local\r\n");
        assert!(!repo.path().join("index.lock").exists());
        assert!(handle.shutdown(Duration::from_secs(3)).await);
    }
}
