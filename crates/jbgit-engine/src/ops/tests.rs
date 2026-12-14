use std::collections::VecDeque;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;

use jbgit_core::{
    FixupKind, GitFailure, GitOp, MergeOptions, Oid, OngoingKind, OngoingStep, PatchSource,
    PullOptions, PushForce, PushTagMode, RebaseOptions, ResetMode, WorktreeBranch,
};

use crate::askpass::AskpassEnv;
use crate::cli::{CliCommand, CliStreamEvent, GitCliOutput, GitCliRunner};
use crate::error::EngineError;
use crate::probe::RepoLocation;

use super::conflict_plan::*;
use super::patch::*;
use super::*;

#[derive(Debug, Clone)]
struct RecordedCall {
    args: Vec<String>,
    stdin: Option<Vec<u8>>,
    is_read_only: bool,
    env: Vec<(String, String)>,
}

struct RecordingCliRunner {
    calls: Mutex<Vec<RecordedCall>>,
    responses: Mutex<VecDeque<GitCliOutput>>,
}

impl RecordingCliRunner {
    fn with_responses(responses: Vec<GitCliOutput>) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            responses: Mutex::new(responses.into()),
        }
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }
}

impl GitCliRunner for RecordingCliRunner {
    fn execute_boxed<'a>(
        &'a self,
        req: CliCommand<'a>,
        _on_event: &'a (dyn Fn(CliStreamEvent) + Send + Sync),
    ) -> Pin<Box<dyn Future<Output = Result<GitCliOutput, EngineError>> + Send + 'a>> {
        self.calls.lock().unwrap().push(RecordedCall {
            args: req.args.to_vec(),
            stdin: req.stdin_payload.map(|b| b.to_vec()),
            is_read_only: req.is_read_only,
            env: req.env.to_vec(),
        });
        let resp = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(GitCliOutput {
                exit_code: 0,
                duration_ms: 1,
                stdout_lines: Vec::new(),
                stderr_lines: Vec::new(),
                index_lock_conflict: None,
            });
        Box::pin(async move { Ok(resp) })
    }
}

fn oid(b: u8) -> Oid {
    Oid::from_bytes([b; 20])
}

fn compiled_args(op: &GitOp) -> Vec<Vec<String>> {
    compile_simple_steps(op)
        .expect("simple op")
        .into_iter()
        .map(|s| s.args)
        .collect()
}

#[test]
fn remote_management_ops_compile_to_git_remote() {
    let v = |xs: &[&str]| vec![xs.iter().map(ToString::to_string).collect::<Vec<_>>()];
    assert_eq!(
        compiled_args(&GitOp::AddRemote {
            name: "fork".into(),
            url: "https://u:secret@h/x.git".into(),
        }),
        v(&["remote", "add", "--", "fork", "https://u:secret@h/x.git"])
    );
    assert_eq!(
        compiled_args(&GitOp::RenameRemote {
            old: "fork".into(),
            new: "mine".into(),
        }),
        v(&["remote", "rename", "--", "fork", "mine"])
    );
    assert_eq!(
        compiled_args(&GitOp::RemoveRemote {
            name: "mine".into()
        }),
        v(&["remote", "remove", "--", "mine"])
    );
    assert_eq!(
        compiled_args(&GitOp::SetRemoteUrl {
            name: "o".into(),
            url: "u".into(),
            push: false,
        }),
        v(&["remote", "set-url", "--", "o", "u"])
    );
    assert_eq!(
        compiled_args(&GitOp::SetRemoteUrl {
            name: "o".into(),
            url: "u".into(),
            push: true,
        }),
        v(&["remote", "set-url", "--push", "--", "o", "u"])
    );
    assert_eq!(
        compiled_args(&GitOp::FetchRemote {
            name: "fork".into()
        }),
        v(&["fetch", "--prune", "--", "fork"])
    );
    assert_eq!(
        compiled_args(&GitOp::Fetch),
        v(&["fetch", "--all", "--prune"])
    );
}

#[test]
fn worktree_ops_compile_to_git_worktree() {
    let v = |xs: &[&str]| vec![xs.iter().map(ToString::to_string).collect::<Vec<_>>()];
    let oid = Oid::from_bytes([0xab; 20]);
    assert_eq!(
        compiled_args(&GitOp::AddWorktree {
            path: PathBuf::from("/w/x"),
            branch: WorktreeBranch::Existing("feature/x".into()),
            force: false,
        }),
        v(&["worktree", "add", "--", "/w/x", "feature/x"])
    );
    assert_eq!(
        compiled_args(&GitOp::AddWorktree {
            path: PathBuf::from("/w/y"),
            branch: WorktreeBranch::New {
                name: "y".into(),
                start: "main".into(),
            },
            force: false,
        }),
        v(&["worktree", "add", "-b", "y", "--", "/w/y", "main"])
    );
    assert_eq!(
        compiled_args(&GitOp::AddWorktree {
            path: PathBuf::from("/w/z"),
            branch: WorktreeBranch::Detached(oid),
            force: false,
        }),
        v(&[
            "worktree",
            "add",
            "--detach",
            "--",
            "/w/z",
            &oid.to_string()
        ])
    );
    assert_eq!(
        compiled_args(&GitOp::AddWorktree {
            path: PathBuf::from("/w/f"),
            branch: WorktreeBranch::Existing("feature/x".into()),
            force: true,
        }),
        v(&["worktree", "add", "--force", "--", "/w/f", "feature/x"])
    );
    assert_eq!(
        compiled_args(&GitOp::RemoveWorktree {
            path: PathBuf::from("/w/x"),
            force: true,
        }),
        v(&["worktree", "remove", "--force", "--", "/w/x"])
    );
    assert_eq!(
        compiled_args(&GitOp::LockWorktree {
            path: PathBuf::from("/w/x"),
            reason: Some(" usb ".into()),
        }),
        v(&["worktree", "lock", "--reason", "usb", "--", "/w/x"])
    );
    assert_eq!(
        compiled_args(&GitOp::LockWorktree {
            path: PathBuf::from("/w/x"),
            reason: Some("  ".into()),
        }),
        v(&["worktree", "lock", "--", "/w/x"])
    );
    assert_eq!(
        compiled_args(&GitOp::UnlockWorktree {
            path: PathBuf::from("/w/x"),
        }),
        v(&["worktree", "unlock", "--", "/w/x"])
    );
    assert_eq!(
        compiled_args(&GitOp::PruneWorktrees),
        v(&["worktree", "prune", "--verbose"])
    );
}

#[tokio::test]
async fn askpass_env_reaches_network_steps_only() {
    let env = AskpassEnv::new(PathBuf::from("/bin/jbgit"), "pipe", "tok");
    let runner = RecordingCliRunner::with_responses(Vec::new());
    let ids = AtomicU64::new(1);
    let seq = GitOp::Sequence(vec![
        GitOp::AddRemote {
            name: "fork".into(),
            url: "u".into(),
        },
        GitOp::FetchRemote {
            name: "fork".into(),
        },
        GitOp::Pull {
            options: PullOptions::default(),
        },
        GitOp::Checkout {
            target: "main".into(),
            detach: false,
        },
    ]);
    let res = run_git_op(&runner, &dummy_loc(), &ids, seq, Some(&env), |_| {}).await;
    assert!(res.outcome.success);
    let calls = runner.calls();
    let has = |c: &RecordedCall, k: &str| c.env.iter().any(|(n, _)| n == k);
    assert_eq!(calls.len(), 4);
    assert!(!has(&calls[0], "GIT_ASKPASS"), "remote add is local");
    assert!(has(&calls[1], "GIT_ASKPASS") && has(&calls[1], "JBGIT_ASKPASS_TOKEN"));
    assert!(has(&calls[1], "SSH_ASKPASS_REQUIRE"));
    assert!(
        has(&calls[2], "GIT_ASKPASS"),
        "pull keeps GIT_EDITOR and adds askpass"
    );
    assert!(has(&calls[2], "GIT_EDITOR"));
    assert!(calls[3].env.is_empty(), "checkout is local");

    let plain = RecordingCliRunner::with_responses(Vec::new());
    let _ = run_git_op(&plain, &dummy_loc(), &ids, GitOp::Fetch, None, |_| {}).await;
    assert!(plain.calls()[0].env.is_empty());
}

fn dummy_loc() -> RepoLocation {
    RepoLocation {
        workdir: PathBuf::from("/repo"),
        git_dir: PathBuf::from("/repo/.git"),
        common_dir: PathBuf::from("/repo/.git"),
        is_bare: false,
        repo_name: "repo".into(),
    }
}

#[test]
fn path_bearing_ops_switch_to_pathspec_from_file_above_threshold() {
    let many: Vec<String> = (0..55).map(|i| format!("dir/file {i}.rs")).collect();

    for op in [
        GitOp::CheckoutPaths {
            rev: "HEAD~1".into(),
            paths: many.clone(),
        },
        GitOp::IntentToAdd {
            paths: many.clone(),
        },
        GitOp::StashPush {
            message: Some("wip".into()),
            include_untracked: true,
            keep_index: false,
            paths: many.clone(),
        },
    ] {
        let steps = compile_simple_steps(&op).expect("compiled steps");
        assert!(!steps.is_empty());
        for step in &steps {
            assert!(
                step.args.contains(&"--pathspec-from-file=-".to_string()),
                "op {op:?} step {:?} missed --pathspec-from-file=-",
                step.args
            );
            assert!(step.args.contains(&"--pathspec-file-nul".to_string()));
            let payload = step.stdin.as_ref().expect("nul-delimited stdin");
            assert_eq!(payload.iter().filter(|&&b| b == 0).count(), 55);
        }
    }

    let unresolve_step = compile_checkout_m_step(&many);
    assert!(
        unresolve_step
            .args
            .contains(&"--pathspec-from-file=-".to_string())
    );
    assert!(
        unresolve_step
            .args
            .contains(&"--pathspec-file-nul".to_string())
    );
    assert_eq!(
        unresolve_step
            .stdin
            .as_ref()
            .expect("nul-delimited stdin")
            .iter()
            .filter(|&&b| b == 0)
            .count(),
        55
    );

    let accept_steps = compile_accept_side_steps(&many, &many, true);
    assert_eq!(accept_steps.len(), 3);
    assert_eq!(accept_steps[0].args[0], "checkout");
    assert_eq!(accept_steps[1].args[0], "add");
    assert_eq!(accept_steps[2].args[0], "rm");
    for step in &accept_steps {
        assert!(step.args.contains(&"--pathspec-from-file=-".to_string()));
        assert!(step.args.contains(&"--pathspec-file-nul".to_string()));
        let payload = step.stdin.as_ref().expect("nul-delimited stdin");
        assert_eq!(payload.iter().filter(|&&b| b == 0).count(), 55);
    }
}

#[test]
fn compiles_patch_sources_and_common_ops() {
    let push = GitOp::Push {
        branch: "feat".into(),
        remote: "origin".into(),
        remote_branch: "feat".into(),
        set_upstream: true,
        force: PushForce::None,
        tags: PushTagMode::None,
        up_to: Some(oid(7)),
        no_verify: false,
        expected_remote_oid: None,
    };
    assert_eq!(
        compile_simple_steps(&push).unwrap()[0].args,
        vec![
            "push".to_string(),
            "--porcelain".into(),
            "--set-upstream".into(),
            "--".into(),
            "origin".into(),
            format!("{}:refs/heads/feat", oid(7)),
        ]
    );

    let push_custom = GitOp::Push {
        branch: "local-feat".into(),
        remote: "upstream".into(),
        remote_branch: "team/feat".into(),
        set_upstream: false,
        force: PushForce::WithLease,
        tags: PushTagMode::Follow,
        up_to: None,
        no_verify: false,
        expected_remote_oid: None,
    };
    assert_eq!(
        compile_simple_steps(&push_custom).unwrap()[0].args,
        vec![
            "push",
            "--porcelain",
            "--force-with-lease",
            "--follow-tags",
            "--",
            "upstream",
            "refs/heads/local-feat:refs/heads/team/feat",
        ]
    );

    let push_lease_pinned = GitOp::Push {
        branch: "local-feat".into(),
        remote: "origin".into(),
        remote_branch: "feat".into(),
        set_upstream: false,
        force: PushForce::WithLease,
        tags: PushTagMode::None,
        up_to: None,
        no_verify: true,
        expected_remote_oid: Some(oid(5)),
    };
    assert_eq!(
        compile_simple_steps(&push_lease_pinned).unwrap()[0].args,
        vec![
            "push".to_string(),
            "--porcelain".into(),
            "--no-verify".into(),
            format!("--force-with-lease=refs/heads/feat:{}", oid(5)),
            "--".into(),
            "origin".into(),
            "refs/heads/local-feat:refs/heads/feat".into(),
        ]
    );

    let push_detached = GitOp::Push {
        branch: "HEAD".into(),
        remote: "origin".into(),
        remote_branch: "rescue".into(),
        set_upstream: true, // Ignored for detached HEAD
        force: PushForce::None,
        tags: PushTagMode::None,
        up_to: Some(oid(8)),
        no_verify: false,
        expected_remote_oid: None,
    };
    assert_eq!(
        compile_simple_steps(&push_detached).unwrap()[0].args,
        vec![
            "push".to_string(),
            "--porcelain".into(),
            "--".into(),
            "origin".into(),
            format!("{}:refs/heads/rescue", oid(8)),
        ]
    );

    let push_force_all = GitOp::Push {
        branch: "dev".into(),
        remote: "origin".into(),
        remote_branch: String::new(),
        set_upstream: false,
        force: PushForce::Force,
        tags: PushTagMode::All,
        up_to: None,
        no_verify: false,
        expected_remote_oid: None,
    };
    assert_eq!(
        compile_simple_steps(&push_force_all).unwrap()[0].args,
        vec![
            "push",
            "--porcelain",
            "--force",
            "--tags",
            "--",
            "origin",
            "refs/heads/dev:refs/heads/dev",
        ]
    );

    let set_id = GitOp::SetIdentity {
        name: "Alice".into(),
        email: "alice@example.com".into(),
        global: true,
    };
    let id_steps = compile_simple_steps(&set_id).unwrap();
    assert_eq!(id_steps.len(), 2);
    assert_eq!(
        id_steps[0].args,
        vec!["config", "--global", "--", "user.name", "Alice"]
    );
    assert_eq!(
        id_steps[1].args,
        vec![
            "config",
            "--global",
            "--",
            "user.email",
            "alice@example.com"
        ]
    );

    let set_up = GitOp::SetUpstream {
        branch: "feat".into(),
        upstream: "origin/feat".into(),
    };
    assert_eq!(
        compile_simple_steps(&set_up).unwrap()[0].args,
        vec!["branch", "--set-upstream-to=origin/feat", "--", "feat"]
    );

    let tag_light = GitOp::CreateTag {
        name: "-tricky".into(),
        target: oid(1),
        message: None,
        force: true,
        sign: false,
    };
    assert_eq!(
        compile_simple_steps(&tag_light).unwrap()[0].args,
        vec!["tag", "-f", "--", "-tricky", &oid(1).to_string()]
    );

    let tag_ann = GitOp::CreateTag {
        name: "v1.0".into(),
        target: oid(1),
        message: Some("release".into()),
        force: false,
        sign: false,
    };
    assert_eq!(
        compile_simple_steps(&tag_ann).unwrap()[0].args,
        vec![
            "tag",
            "-a",
            "-m",
            "release",
            "--",
            "v1.0",
            &oid(1).to_string()
        ]
    );

    let tag_signed = GitOp::CreateTag {
        name: "v2.0".into(),
        target: oid(1),
        message: None,
        force: false,
        sign: true,
    };
    assert_eq!(
        compile_simple_steps(&tag_signed).unwrap()[0].args,
        vec!["tag", "-s", "-m", "v2.0", "--", "v2.0", &oid(1).to_string()]
    );

    let bisect_start = GitOp::BisectStart {
        bad: Some("HEAD".into()),
        good: vec!["abc1234".into()],
    };
    assert_eq!(
        compile_simple_steps(&bisect_start).unwrap()[0].args,
        vec!["bisect", "start", "HEAD", "abc1234"]
    );
    assert_eq!(
        compile_simple_steps(&GitOp::BisectMark {
            good: true,
            rev: None,
        })
        .unwrap()[0]
            .args,
        vec!["bisect", "good"]
    );
    assert_eq!(
        compile_simple_steps(&GitOp::BisectMark {
            good: false,
            rev: Some("deadbeef".into()),
        })
        .unwrap()[0]
            .args,
        vec!["bisect", "bad", "deadbeef"]
    );
    assert_eq!(
        compile_simple_steps(&GitOp::BisectSkip).unwrap()[0].args,
        vec!["bisect", "skip"]
    );
    assert_eq!(
        compile_simple_steps(&GitOp::BisectReset).unwrap()[0].args,
        vec!["bisect", "reset"]
    );

    let tag_del = GitOp::DeleteTag {
        name: "v1.0".into(),
        tip: oid(1),
    };
    assert_eq!(
        compile_simple_steps(&tag_del).unwrap()[0].args,
        vec!["tag", "-d", "--", "v1.0"]
    );

    let tag_restore = GitOp::RestoreTag {
        name: "v1.0".into(),
        oid: oid(1),
    };
    assert_eq!(
        compile_simple_steps(&tag_restore).unwrap()[0].args,
        vec!["tag", "--", "v1.0", &oid(1).to_string()]
    );

    let tag_del_remote = GitOp::DeleteRemoteTag {
        remote: "origin".into(),
        name: "v1.0".into(),
    };
    assert_eq!(
        compile_simple_steps(&tag_del_remote).unwrap()[0].args,
        vec!["push", "--delete", "--", "origin", "refs/tags/v1.0"]
    );

    let tag_push = GitOp::PushTag {
        remote: "origin".into(),
        name: "v1.0".into(),
        force: true,
    };
    assert_eq!(
        compile_simple_steps(&tag_push).unwrap()[0].args,
        vec![
            "push",
            "--force",
            "--",
            "origin",
            "refs/tags/v1.0:refs/tags/v1.0",
        ]
    );

    let patch_commits = PatchSource::Commits {
        oids: vec![oid(2), oid(1)],
        base: None,
    };
    let fwd_steps = compile_patch_source(&patch_commits, false, true);
    assert_eq!(fwd_steps.len(), 2);
    assert_eq!(
        fwd_steps[0].args,
        vec!["format-patch", "--stdout", "-1", &oid(1).to_string()]
    );
    assert_eq!(
        fwd_steps[1].args,
        vec!["format-patch", "--stdout", "-1", &oid(2).to_string()]
    );
    let rev_steps = compile_patch_source(&patch_commits, true, true);
    assert_eq!(rev_steps.len(), 2);
    assert_eq!(
        rev_steps[0].args,
        vec!["show", "--format=", "--patch", "-R", &oid(2).to_string()]
    );
    assert_eq!(
        rev_steps[1].args,
        vec!["show", "--format=", "--patch", "-R", &oid(1).to_string()]
    );

    let patch_file = PatchSource::CommitFile {
        oid: oid(3),
        path: "src/lib.rs".into(),
    };
    assert_eq!(
        compile_patch_source(&patch_file, false, true)[0].args,
        vec![
            "show",
            "--format=",
            "--patch",
            &oid(3).to_string(),
            "--",
            "src/lib.rs"
        ]
    );
    assert_eq!(
        compile_patch_source(&patch_file, true, true)[0].args,
        vec![
            "show",
            "--format=",
            "--patch",
            "-R",
            &oid(3).to_string(),
            "--",
            "src/lib.rs"
        ]
    );

    let patch_stage = PatchSource::StagePaths {
        staged: vec!["both.rs".into(), "staged.rs".into()],
        unstaged: vec!["both.rs".into(), "work.rs".into()],
        untracked: vec!["new.rs".into()],
    };
    let stage_steps = compile_patch_source(&patch_stage, false, true);
    assert_eq!(stage_steps.len(), 3);
    assert_eq!(stage_steps[0].args, vec!["diff", "HEAD", "--", "both.rs"]);
    assert_eq!(
        stage_steps[1].args,
        vec!["diff", "--cached", "--", "staged.rs"]
    );
    assert_eq!(stage_steps[2].args, vec!["diff", "--", "work.rs"]);

    let restore_wt = GitOp::RestorePaths {
        rev: oid(4).to_string(),
        paths: vec!["a.rs".into(), "b.rs".into()],
        staged: false,
        worktree: true,
    };
    assert_eq!(
        compile_simple_steps(&restore_wt).unwrap()[0].args,
        vec![
            "restore",
            &format!("--source={}", oid(4)),
            "--worktree",
            "--",
            "a.rs",
            "b.rs",
        ]
    );
    let restore_both = GitOp::RestorePaths {
        rev: oid(4).to_string(),
        paths: vec!["a.rs".into()],
        staged: true,
        worktree: true,
    };
    assert_eq!(
        compile_simple_steps(&restore_both).unwrap()[0].args,
        vec![
            "restore",
            &format!("--source={}", oid(4)),
            "--staged",
            "--worktree",
            "--",
            "a.rs",
        ]
    );

    let ongoing = GitOp::Ongoing {
        kind: OngoingKind::Rebase,
        step: OngoingStep::Continue,
    };
    let steps = compile_simple_steps(&ongoing).unwrap();
    assert_eq!(steps[0].args, vec!["rebase", "--continue"]);
    assert_eq!(steps[0].env, vec![("GIT_EDITOR".into(), ":".into())]);

    let reset = GitOp::Reset {
        mode: ResetMode::Keep,
        target: oid(5),
    };
    assert_eq!(
        compile_simple_steps(&reset).unwrap()[0].args,
        vec!["reset", "--keep", &oid(5).to_string()]
    );
}

#[tokio::test]
async fn recording_runner_classifies_push_rejected_and_propagates_index_lock() {
    let runner = RecordingCliRunner::with_responses(vec![GitCliOutput {
        exit_code: 1,
        duration_ms: 5,
        stdout_lines: Vec::new(),
        stderr_lines: vec!["! [rejected] main -> main (non-fast-forward)".into()],
        index_lock_conflict: None,
    }]);
    let ids = AtomicU64::new(1);
    let res = run_git_op(
        &runner,
        &dummy_loc(),
        &ids,
        GitOp::Push {
            branch: "main".into(),
            remote: "origin".into(),
            remote_branch: "main".into(),
            set_upstream: false,
            force: PushForce::None,
            tags: PushTagMode::None,
            up_to: None,
            no_verify: false,
            expected_remote_oid: None,
        },
        None,
        |_| {},
    )
    .await;
    assert!(!res.outcome.success);
    assert_eq!(res.outcome.failure, Some(GitFailure::PushRejected));
    assert!(res.index_lock.is_none());
    let calls = runner.calls();
    assert!(!calls[0].is_read_only);
    assert_eq!(
        calls[0].args,
        vec![
            "push",
            "--porcelain",
            "--",
            "origin",
            "refs/heads/main:refs/heads/main"
        ]
    );
    assert!(calls[0].stdin.is_none());
    assert!(calls[0].env.is_empty());

    let lock_runner = RecordingCliRunner::with_responses(vec![GitCliOutput {
        exit_code: 128,
        duration_ms: 2,
        stdout_lines: Vec::new(),
        stderr_lines: vec!["fatal: Unable to create '.git/index.lock': File exists.".into()],
        index_lock_conflict: Some((
            PathBuf::from("/repo/.git/index.lock"),
            "index.lock exists".into(),
        )),
    }]);
    let lock_res = run_git_op(
        &lock_runner,
        &dummy_loc(),
        &ids,
        GitOp::Checkout {
            target: "main".into(),
            detach: false,
        },
        None,
        |_| {},
    )
    .await;
    assert!(!lock_res.outcome.success);
    let conflict = lock_res
        .index_lock
        .expect("index.lock conflict must be surfaced");
    assert_eq!(conflict.retry_args, vec!["checkout", "main"]);
    assert_eq!(conflict.lock_path, PathBuf::from("/repo/.git/index.lock"));
}

#[tokio::test]
async fn sequence_stops_on_first_failure_preserving_inner_op_and_failure() {
    let runner = RecordingCliRunner::with_responses(vec![
        GitCliOutput {
            exit_code: 0,
            duration_ms: 2,
            stdout_lines: Vec::new(),
            stderr_lines: Vec::new(),
            index_lock_conflict: None,
        },
        GitCliOutput {
            exit_code: 1,
            duration_ms: 3,
            stdout_lines: Vec::new(),
            stderr_lines: vec!["CONFLICT (content): Merge conflict in src/lib.rs".into()],
            index_lock_conflict: None,
        },
    ]);
    let ids = AtomicU64::new(1);
    let seq = GitOp::Sequence(vec![
        GitOp::Fetch,
        GitOp::Rebase {
            options: RebaseOptions::onto("origin/main", None),
        },
        GitOp::Push {
            branch: "main".into(),
            remote: "origin".into(),
            remote_branch: "main".into(),
            set_upstream: false,
            force: PushForce::None,
            tags: PushTagMode::None,
            up_to: None,
            no_verify: false,
            expected_remote_oid: None,
        },
    ]);
    let res = run_git_op(&runner, &dummy_loc(), &ids, seq, None, |_| {}).await;
    assert!(!res.outcome.success);
    assert_eq!(res.outcome.failure, Some(GitFailure::Conflicts));
    assert!(matches!(res.outcome.op, GitOp::Rebase { .. }));
    assert_eq!(runner.calls().len(), 2);
}

#[test]
fn merge_compiles_default_regression_and_every_option() {
    let plain = GitOp::Merge {
        rev: "feat".into(),
        options: MergeOptions::default(),
    };
    let steps = compile_simple_steps(&plain).unwrap();
    assert_eq!(steps[0].args, vec!["merge", "--no-edit", "--", "feat"]);
    assert!(steps[0].stdin.is_none());
    assert_eq!(steps[0].env, vec![("GIT_EDITOR".into(), ":".into())]);

    let full = GitOp::Merge {
        rev: "origin/feat".into(),
        options: MergeOptions {
            ff: jbgit_core::FastForward::NoFf,
            squash: false,
            no_commit: false,
            message: Some("Merge feat\n\nwith body line\n".into()),
            strategy: Some("ours".into()),
            strategy_option: Some("theirs".into()),
            allow_unrelated: true,
        },
    };
    let step = &compile_simple_steps(&full).unwrap()[0];
    assert_eq!(
        step.args,
        vec![
            "merge",
            "--no-ff",
            "-s",
            "ours",
            "-X",
            "theirs",
            "--allow-unrelated-histories",
            "-m",
            "Merge feat\n\nwith body line",
            "--",
            "origin/feat",
        ]
    );
    assert!(step.stdin.is_none());

    let squash = GitOp::Merge {
        rev: "feat".into(),
        options: MergeOptions {
            squash: true,
            ..Default::default()
        },
    };
    assert_eq!(
        compile_simple_steps(&squash).unwrap()[0].args,
        vec!["merge", "--squash", "--no-edit", "--", "feat"]
    );

    let ff_only_no_commit = GitOp::Merge {
        rev: "feat".into(),
        options: MergeOptions {
            ff: jbgit_core::FastForward::FfOnly,
            ..Default::default()
        },
    };
    assert_eq!(
        compile_simple_steps(&ff_only_no_commit).unwrap()[0].args,
        vec!["merge", "--ff-only", "--no-edit", "--", "feat"]
    );

    let no_commit = GitOp::Merge {
        rev: "feat".into(),
        options: MergeOptions {
            no_commit: true,
            ff: jbgit_core::FastForward::NoFf,
            ..Default::default()
        },
    };
    assert_eq!(
        compile_simple_steps(&no_commit).unwrap()[0].args,
        vec!["merge", "--no-ff", "--no-commit", "--no-edit", "--", "feat"]
    );
    assert!(
        compile_simple_steps(&GitOp::UpdateProject {
            mode: None,
            save_changes: true,
            update_other_branches: true,
            update_submodules: false,
        })
        .is_none()
    );
}

#[test]
fn branch_ref_table_and_prepared_message_parsing() {
    let lines = vec![
        format!(
            "refs/heads/main\t{}\trefs/remotes/origin/main\torigin/main\t*",
            oid(1)
        ),
        format!("refs/heads/topic\t{}\t\t\t ", oid(2)),
        format!("refs/remotes/origin/main\t{}\t\t\t", oid(3)),
        "garbage line".to_string(),
    ];
    let table = parse_branch_refs(&lines);
    assert_eq!(table.heads.len(), 2);
    let cur = table.current().unwrap();
    assert_eq!(cur.name, "main");
    assert_eq!(cur.upstream, "refs/remotes/origin/main");
    assert_eq!(cur.upstream_short, "origin/main");
    assert_eq!(table.tip("refs/remotes/origin/main"), Some(oid(3)));
    assert!(table.heads[1].upstream.is_empty());
    assert!(!table.heads[1].is_head);

    assert_eq!(
        clean_prepared_message(
            "Squashed commit of the following:\n\ncommit abc\n# Conflicts:\n#\tx.rs\n\n"
        ),
        Some("Squashed commit of the following:\n\ncommit abc".to_string())
    );
    assert_eq!(clean_prepared_message("# only comments\n"), None);
}

#[tokio::test]
async fn update_project_bails_without_upstream_or_on_detached_head() {
    let detached = RecordingCliRunner::with_responses(vec![GitCliOutput {
        exit_code: 0,
        duration_ms: 1,
        stdout_lines: vec![format!("refs/heads/main\t{}\t\t\t ", oid(1))],
        stderr_lines: Vec::new(),
        index_lock_conflict: None,
    }]);
    let ids = AtomicU64::new(1);
    let op = GitOp::UpdateProject {
        mode: Some(jbgit_core::UpdateMode::Merge),
        save_changes: true,
        update_other_branches: true,
        update_submodules: false,
    };
    let res = run_git_op(&detached, &dummy_loc(), &ids, op.clone(), None, |_| {}).await;
    assert!(!res.outcome.success);
    assert!(
        matches!(res.outcome.failure, Some(GitFailure::Other(ref m)) if m.contains("detached"))
    );
    assert_eq!(detached.calls().len(), 1, "nothing is stashed or fetched");

    let untracked = RecordingCliRunner::with_responses(vec![GitCliOutput {
        exit_code: 0,
        duration_ms: 1,
        stdout_lines: vec![format!("refs/heads/main\t{}\t\t\t*", oid(1))],
        stderr_lines: Vec::new(),
        index_lock_conflict: None,
    }]);
    let res = run_git_op(&untracked, &dummy_loc(), &ids, op, None, |_| {}).await;
    assert!(
        matches!(res.outcome.failure, Some(GitFailure::Other(ref m)) if m.contains("no upstream"))
    );
    let calls = untracked.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].is_read_only);
    assert_eq!(calls[0].args[0], "for-each-ref");
}

#[tokio::test]
async fn askpass_env_is_passed_to_submodule_update_and_omitted_for_local_ops() {
    let askpass = AskpassEnv::new(PathBuf::from("/usr/bin/jbgit"), "pipe://test", "tok");
    let ids = AtomicU64::new(1);

    let runner = RecordingCliRunner::with_responses(Vec::new());
    let res = run_git_op(
        &runner,
        &dummy_loc(),
        &ids,
        GitOp::SubmoduleUpdate {
            path: Some("vendor/lib".into()),
        },
        Some(&askpass),
        |_| {},
    )
    .await;
    assert!(res.outcome.success);
    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert!(
        calls[0].env.iter().any(|(k, _)| k == "GIT_ASKPASS"),
        "SubmoduleUpdate must receive GIT_ASKPASS: {:?}",
        calls[0].env
    );

    let local_runner = RecordingCliRunner::with_responses(Vec::new());
    let local_res = run_git_op(
        &local_runner,
        &dummy_loc(),
        &ids,
        GitOp::CreateBranch {
            name: "topic".into(),
            start: "HEAD".into(),
            force: false,
            track: false,
        },
        Some(&askpass),
        |_| {},
    )
    .await;
    assert!(local_res.outcome.success);
    let local_calls = local_runner.calls();
    assert_eq!(local_calls.len(), 1);
    assert!(
        local_calls[0].env.is_empty(),
        "local ops must not receive askpass env: {:?}",
        local_calls[0].env
    );
}

#[test]
fn pull_rebase_reword_and_fixup_compile_all_options() {
    // Default Pull keeps legacy `pull --no-edit`.
    let default_pull = compile_simple_steps(&GitOp::Pull {
        options: PullOptions::default(),
    })
    .unwrap();
    assert_eq!(default_pull[0].args, vec!["pull", "--no-edit"]);
    assert_eq!(default_pull[0].env, vec![("GIT_EDITOR".into(), ":".into())]);

    // Pull with rebase + no-verify + remote + branch.
    let rebase_pull = compile_simple_steps(&GitOp::Pull {
        options: PullOptions {
            remote: Some("origin".into()),
            branch: Some("main".into()),
            rebase: true,
            no_verify: true,
            ..Default::default()
        },
    })
    .unwrap();
    assert_eq!(
        rebase_pull[0].args,
        vec!["pull", "--rebase", "--no-verify", "--", "origin", "main"]
    );

    // Pull with --ff-only / --squash / --no-commit.
    let ff_pull = compile_simple_steps(&GitOp::Pull {
        options: PullOptions {
            ff: jbgit_core::FastForward::FfOnly,
            ..Default::default()
        },
    })
    .unwrap();
    assert_eq!(ff_pull[0].args, vec!["pull", "--ff-only", "--no-edit"]);

    let squash_pull = compile_simple_steps(&GitOp::Pull {
        options: PullOptions {
            squash: true,
            no_commit: true,
            remote: Some("upstream".into()),
            branch: Some("dev".into()),
            ..Default::default()
        },
    })
    .unwrap();
    assert_eq!(
        squash_pull[0].args,
        vec!["pull", "--squash", "--no-commit", "--", "upstream", "dev"]
    );

    // Rebase simple, --onto, --root, and all flags.
    let plain_rebase = compile_simple_steps(&GitOp::Rebase {
        options: RebaseOptions::onto("main", Some("feat".into())),
    })
    .unwrap();
    assert_eq!(plain_rebase[0].args, vec!["rebase", "--", "main", "feat"]);
    assert_eq!(plain_rebase[0].env, vec![("GIT_EDITOR".into(), ":".into())]);

    let onto_rebase = compile_simple_steps(&GitOp::Rebase {
        options: RebaseOptions {
            onto: "main".into(),
            upstream: Some("old-base".into()),
            branch: Some("topic".into()),
            interactive: false,
            rebase_merges: true,
            update_refs: true,
            keep_empty: true,
            autosquash: true,
            root: false,
        },
    })
    .unwrap();
    assert_eq!(
        onto_rebase[0].args,
        vec![
            "rebase",
            "-i",
            "--rebase-merges",
            "--update-refs",
            "--keep-empty",
            "--autosquash",
            "--onto",
            "main",
            "--",
            "old-base",
            "topic",
        ]
    );
    assert!(
        onto_rebase[0]
            .env
            .iter()
            .any(|(k, v)| k == "GIT_SEQUENCE_EDITOR" && v == ":")
    );

    let root_rebase = compile_simple_steps(&GitOp::Rebase {
        options: RebaseOptions {
            onto: String::new(),
            root: true,
            keep_empty: true,
            ..Default::default()
        },
    })
    .unwrap();
    assert_eq!(
        root_rebase[0].args,
        vec!["rebase", "--keep-empty", "--root"]
    );

    // RewordHead respects hooks by default, passes --no-verify only when requested.
    let reword_hooks = compile_simple_steps(&GitOp::RewordHead {
        message: "new msg".into(),
        no_verify: false,
    })
    .unwrap();
    assert_eq!(
        reword_hooks[0].args,
        vec!["commit", "--amend", "--only", "--allow-empty", "-F", "-"]
    );
    let reword_no_verify = compile_simple_steps(&GitOp::RewordHead {
        message: "new msg".into(),
        no_verify: true,
    })
    .unwrap();
    assert_eq!(
        reword_no_verify[0].args,
        vec![
            "commit",
            "--amend",
            "--only",
            "--allow-empty",
            "--no-verify",
            "-F",
            "-"
        ]
    );

    // FixupCommit split: Fixup!, Squash!, and Fixup & Autosquash.
    let fixup_only = compile_simple_steps(&GitOp::FixupCommit {
        target: oid(1),
        kind: FixupKind::Fixup,
        base: Some(oid(2)),
        autosquash: false,
    })
    .unwrap();
    assert_eq!(fixup_only.len(), 1);
    assert_eq!(
        fixup_only[0].args,
        vec!["commit", &format!("--fixup={}", oid(1))]
    );

    let squash_only = compile_simple_steps(&GitOp::FixupCommit {
        target: oid(1),
        kind: FixupKind::Squash,
        base: Some(oid(2)),
        autosquash: false,
    })
    .unwrap();
    assert_eq!(squash_only.len(), 1);
    assert_eq!(
        squash_only[0].args,
        vec!["commit", "--no-edit", &format!("--squash={}", oid(1))]
    );

    let fixup_auto = compile_simple_steps(&GitOp::FixupCommit {
        target: oid(1),
        kind: FixupKind::Fixup,
        base: Some(oid(2)),
        autosquash: true,
    })
    .unwrap();
    assert_eq!(fixup_auto.len(), 2);
    assert_eq!(
        fixup_auto[1].args,
        vec![
            "rebase",
            "-i",
            "--autosquash",
            "--autostash",
            &oid(2).to_string()
        ]
    );
}

#[test]
fn issue_06_ops_compile_upstream_cherry_pick_revert_and_stash_flags() {
    let s = compile_simple_steps(&GitOp::SetUpstream {
        branch: "feat".into(),
        upstream: "origin/feat".into(),
    })
    .unwrap();
    assert_eq!(
        s[0].args,
        vec!["branch", "--set-upstream-to=origin/feat", "--", "feat"]
    );

    let s = compile_simple_steps(&GitOp::UnsetUpstream {
        branch: "feat".into(),
    })
    .unwrap();
    assert_eq!(s[0].args, vec!["branch", "--unset-upstream", "--", "feat"]);

    let s = compile_simple_steps(&GitOp::CheckoutNewBranch {
        name: "feat".into(),
        start: "origin/feat".into(),
        track: true,
        force: true,
    })
    .unwrap();
    assert_eq!(
        s[0].args,
        vec!["checkout", "-B", "feat", "--track", "origin/feat"]
    );

    let s = compile_simple_steps(&GitOp::CreateBranch {
        name: "feat".into(),
        start: "origin/feat".into(),
        force: true,
        track: true,
    })
    .unwrap();
    assert_eq!(
        s[0].args,
        vec!["branch", "-f", "--track", "--", "feat", "origin/feat"]
    );

    let target = oid(7);
    let s = compile_simple_steps(&GitOp::CherryPick {
        oids: vec![target],
        no_commit: true,
        record_origin: true,
        mainline: Some(1),
    })
    .unwrap();
    assert_eq!(
        s[0].args,
        vec!["cherry-pick", "-n", "-m", "1", &target.to_string()]
    );

    let s = compile_simple_steps(&GitOp::CherryPick {
        oids: vec![target],
        no_commit: false,
        record_origin: true,
        mainline: Some(2),
    })
    .unwrap();
    assert_eq!(
        s[0].args,
        vec!["cherry-pick", "-x", "-m", "2", &target.to_string()]
    );

    let s = compile_simple_steps(&GitOp::Revert {
        oids: vec![target],
        no_commit: true,
        mainline: Some(1),
    })
    .unwrap();
    assert_eq!(
        s[0].args,
        vec!["revert", "-n", "-m", "1", &target.to_string()]
    );

    let s = compile_simple_steps(&GitOp::Revert {
        oids: vec![target],
        no_commit: false,
        mainline: Some(2),
    })
    .unwrap();
    assert_eq!(
        s[0].args,
        vec!["revert", "--no-edit", "-m", "2", &target.to_string()]
    );

    let s = compile_simple_steps(&GitOp::StashPush {
        message: Some("save".into()),
        include_untracked: true,
        keep_index: true,
        paths: vec!["a.txt".into()],
    })
    .unwrap();
    assert_eq!(
        s[0].args,
        vec![
            "stash",
            "push",
            "--include-untracked",
            "--keep-index",
            "-m",
            "save",
            "--",
            "a.txt"
        ]
    );

    let s = compile_simple_steps(&GitOp::StashApply {
        index: 1,
        pop: false,
        reinstate_index: true,
    })
    .unwrap();
    assert_eq!(s[0].args, vec!["stash", "apply", "--index", "stash@{1}"]);

    let s = compile_simple_steps(&GitOp::StashApply {
        index: 0,
        pop: true,
        reinstate_index: true,
    })
    .unwrap();
    assert_eq!(s[0].args, vec!["stash", "pop", "--index", "stash@{0}"]);
}

#[test]
fn flag_like_remote_and_ref_arguments_are_separated_by_double_dash() {
    let assert_after_dd = |args: &[String], value: &str| {
        let dd = args
            .iter()
            .position(|a| a == "--")
            .unwrap_or_else(|| panic!("missing `--` in {args:?}"));
        let val = args
            .iter()
            .position(|a| a == value)
            .unwrap_or_else(|| panic!("missing `{value}` in {args:?}"));
        assert!(
            val > dd,
            "expected `{value}` after `--` in {args:?} (dd={dd}, val={val})"
        );
    };

    let evil = "--upload-pack=evil";
    let evil_push = "--receive-pack=evil";
    let evil_exec = "--exec=evil";

    let s = compile_simple_steps(&GitOp::DeleteRemoteTag {
        remote: evil_push.into(),
        name: "-tricky".into(),
    })
    .unwrap();
    assert_after_dd(&s[0].args, evil_push);
    assert_after_dd(&s[0].args, "refs/tags/-tricky");

    let s = compile_simple_steps(&GitOp::PushTag {
        remote: evil_push.into(),
        name: "-tricky".into(),
        force: false,
    })
    .unwrap();
    assert_after_dd(&s[0].args, evil_push);

    let s = compile_simple_steps(&GitOp::FetchRemote { name: evil.into() }).unwrap();
    assert_after_dd(&s[0].args, evil);

    let s = compile_simple_steps(&GitOp::Push {
        branch: "main".into(),
        remote: evil_push.into(),
        remote_branch: "main".into(),
        set_upstream: false,
        force: PushForce::None,
        tags: PushTagMode::None,
        up_to: None,
        no_verify: false,
        expected_remote_oid: None,
    })
    .unwrap();
    assert_after_dd(&s[0].args, evil_push);

    let s = compile_simple_steps(&GitOp::UpdateBranch {
        branch: "main".into(),
        remote: evil.into(),
        remote_branch: "main".into(),
    })
    .unwrap();
    assert_after_dd(&s[0].args, evil);

    let s = compile_simple_steps(&GitOp::Unshallow {
        remote: evil.into(),
    })
    .unwrap();
    assert_after_dd(&s[0].args, evil);

    let s = compile_simple_steps(&GitOp::StashBranch {
        index: 0,
        name: "-tricky".into(),
    })
    .unwrap();
    assert_after_dd(&s[0].args, "-tricky");

    let s = compile_simple_steps(&GitOp::Merge {
        rev: evil_exec.into(),
        options: MergeOptions::default(),
    })
    .unwrap();
    assert_after_dd(&s[0].args, evil_exec);

    let s = compile_simple_steps(&GitOp::Pull {
        options: PullOptions {
            remote: Some(evil.into()),
            branch: Some("-tricky".into()),
            ..Default::default()
        },
    })
    .unwrap();
    assert_after_dd(&s[0].args, evil);
    assert_after_dd(&s[0].args, "-tricky");

    let s = compile_simple_steps(&GitOp::Rebase {
        options: RebaseOptions {
            onto: evil_exec.into(),
            upstream: Some("-up".into()),
            branch: Some("-br".into()),
            ..Default::default()
        },
    })
    .unwrap();
    assert_after_dd(&s[0].args, "-up");
    assert_after_dd(&s[0].args, "-br");

    let s = compile_simple_steps(&GitOp::Rebase {
        options: RebaseOptions {
            onto: evil_exec.into(),
            ..Default::default()
        },
    })
    .unwrap();
    assert_after_dd(&s[0].args, evil_exec);

    let s = compile_simple_steps(&GitOp::Rebase {
        options: RebaseOptions {
            root: true,
            branch: Some(evil_exec.into()),
            ..Default::default()
        },
    })
    .unwrap();
    assert_after_dd(&s[0].args, evil_exec);
}

#[tokio::test]
async fn delete_files_enforces_workdir_containment_and_removes_inside_files() {
    let root = tempfile::tempdir().unwrap();
    let outside = root.path().join("outside.txt");
    std::fs::write(&outside, "keep me").unwrap();

    let repo_dir = root.path().join("repo");
    std::fs::create_dir_all(repo_dir.join("sub")).unwrap();
    // Directory discard consults Git to distinguish ignored and tracked files.
    git2::Repository::init(&repo_dir).unwrap();
    let inside_file = repo_dir.join("untracked.txt");
    let inside_nested = repo_dir.join("sub").join("leaf.txt");
    std::fs::write(&inside_file, "delete me").unwrap();
    std::fs::write(&inside_nested, "delete dir").unwrap();

    let loc = RepoLocation {
        workdir: repo_dir.clone(),
        git_dir: repo_dir.join(".git"),
        common_dir: repo_dir.join(".git"),
        is_bare: false,
        repo_name: "repo".into(),
    };
    let runner = RecordingCliRunner::with_responses(Vec::new());
    let ids = AtomicU64::new(1);

    // Traversal, absolute path, empty path, and repo root must all be rejected.
    for bad in [
        "../outside.txt".to_string(),
        outside.to_string_lossy().into_owned(),
        String::new(),
        ".".to_string(),
    ] {
        let res = run_git_op(
            &runner,
            &loc,
            &ids,
            GitOp::DeleteFiles {
                paths: vec![bad.clone()],
            },
            None,
            |_| {},
        )
        .await;
        assert!(
            !res.outcome.success,
            "DeleteFiles must reject unsafe path `{bad}`"
        );
        assert!(outside.exists(), "outside file must never be deleted");
    }

    // Valid untracked file and directory inside workdir are removed.
    let res = run_git_op(
        &runner,
        &loc,
        &ids,
        GitOp::DeleteFiles {
            paths: vec!["untracked.txt".into(), "sub".into()],
        },
        None,
        |_| {},
    )
    .await;
    assert!(
        res.outcome.success,
        "expected ok: {:?}",
        res.outcome.failure
    );
    assert!(!inside_file.exists());
    assert!(!repo_dir.join("sub").exists());
    assert!(outside.exists());
}

#[tokio::test]
async fn create_patch_file_preserves_crlf_for_git_apply() {
    let dir = tempfile::tempdir().unwrap();
    let git = crate::cli::require_git_executable().expect("git installed");
    let run_git = |args: &[&str]| {
        let out = crate::cli::non_interactive_std_write_command(&git, Some(dir.path()))
            .args(args)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "core.autocrlf", "false"]);

    let file = dir.path().join("win.txt");
    std::fs::write(&file, b"alpha\r\nbeta\r\ngamma\r\n").unwrap();
    run_git(&["add", "win.txt"]);
    run_git(&["commit", "-m", "init crlf"]);

    std::fs::write(&file, b"alpha\r\nbeta_edited\r\ngamma\r\n").unwrap();

    let loc = RepoLocation {
        workdir: dir.path().to_path_buf(),
        git_dir: dir.path().join(".git"),
        common_dir: dir.path().join(".git"),
        is_bare: false,
        repo_name: "crlf".into(),
    };
    let exec = crate::cli::GitCliExecutor::detect().expect("git executor");
    let ids = AtomicU64::new(1);
    let patch_path = dir.path().join("out.patch");
    let res = run_git_op(
        &exec,
        &loc,
        &ids,
        GitOp::CreatePatchFile {
            source: PatchSource::StagePaths {
                staged: Vec::new(),
                unstaged: vec!["win.txt".into()],
                untracked: Vec::new(),
            },
            output: patch_path.clone(),
            reverse: false,
        },
        None,
        |_| {},
    )
    .await;
    assert!(
        res.outcome.success,
        "CreatePatchFile failed: {:?}",
        res.outcome
    );

    let patch_bytes = std::fs::read(&patch_path).unwrap();
    assert!(
        patch_bytes.windows(2).any(|w| w == b"\r\n"),
        "generated patch must preserve CRLF content bytes"
    );

    // Reset worktree file and verify `git apply --check` applies cleanly against CRLF file.
    run_git(&["checkout", "--", "win.txt"]);
    run_git(&["apply", "--check", patch_path.to_str().unwrap()]);
}

#[tokio::test]
async fn rewrite_history_keeps_jbgit_rebase_dir_on_index_lock_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let git_dir = dir.path().join(".git");
    std::fs::create_dir_all(&git_dir).unwrap();
    let loc = RepoLocation {
        workdir: dir.path().to_path_buf(),
        git_dir: git_dir.clone(),
        common_dir: git_dir.clone(),
        is_bare: false,
        repo_name: "repo".into(),
    };
    let runner = RecordingCliRunner::with_responses(vec![GitCliOutput {
        exit_code: 128,
        duration_ms: 1,
        stdout_lines: Vec::new(),
        stderr_lines: vec!["fatal: Unable to create '.git/index.lock': File exists.".into()],
        index_lock_conflict: Some((git_dir.join("index.lock"), "index.lock exists".into())),
    }]);
    let ids = AtomicU64::new(1);
    let res = run_git_op(
        &runner,
        &loc,
        &ids,
        GitOp::RewriteHistory {
            base: Some(oid(1)),
            todo: vec![jbgit_core::TodoEntry::pick(oid(2), "commit")],
            no_verify: false,
        },
        None,
        |_| {},
    )
    .await;
    let conflict = res.index_lock.expect("expected index_lock conflict");
    assert!(
        conflict
            .retry_env
            .iter()
            .any(|(k, _)| k == "GIT_SEQUENCE_EDITOR"),
        "expected GIT_SEQUENCE_EDITOR in retry_env, got {:?}",
        conflict.retry_env
    );
    assert!(
        conflict.retry_env.iter().any(|(k, _)| k == "GIT_EDITOR"),
        "expected GIT_EDITOR in retry_env, got {:?}",
        conflict.retry_env
    );
    assert!(
        git_dir
            .join("jbgit-rebase")
            .join("git-rebase-todo")
            .is_file(),
        ".git/jbgit-rebase must not be deleted when RewriteHistory fails on index.lock"
    );
}

#[tokio::test]
async fn index_lock_conflict_preserves_step_and_askpass_env() {
    let dir = tempfile::tempdir().unwrap();
    let git_dir = dir.path().join(".git");
    std::fs::create_dir_all(&git_dir).unwrap();
    let loc = RepoLocation {
        workdir: dir.path().to_path_buf(),
        git_dir: git_dir.clone(),
        common_dir: git_dir.clone(),
        is_bare: false,
        repo_name: "repo".into(),
    };
    let runner = RecordingCliRunner::with_responses(vec![GitCliOutput {
        exit_code: 128,
        duration_ms: 1,
        stdout_lines: Vec::new(),
        stderr_lines: vec!["fatal: Unable to create '.git/index.lock': File exists.".into()],
        index_lock_conflict: Some((git_dir.join("index.lock"), "index.lock exists".into())),
    }]);
    let ids = AtomicU64::new(1);
    let askpass = crate::askpass::AskpassEnv::new(
        PathBuf::from("/usr/bin/jbgit"),
        "jbgit-test-pipe",
        "0123456789abcdef",
    );
    let res = run_git_op(
        &runner,
        &loc,
        &ids,
        GitOp::Pull {
            options: PullOptions::default(),
        },
        Some(&askpass),
        |_| {},
    )
    .await;
    let conflict = res.index_lock.expect("expected index_lock conflict");
    assert!(
        conflict
            .retry_env
            .iter()
            .any(|(k, v)| k == "GIT_EDITOR" && v == ":"),
        "expected GIT_EDITOR=: in retry_env, got {:?}",
        conflict.retry_env
    );
    assert!(
        conflict
            .retry_env
            .iter()
            .any(|(k, v)| k == "GIT_ASKPASS" && v.contains("jbgit")),
        "expected GIT_ASKPASS in retry_env, got {:?}",
        conflict.retry_env
    );
}

#[tokio::test]
async fn smart_merge_untracked_stash_restore_failure_is_not_classified_as_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let git_dir = dir.path().join(".git");
    std::fs::create_dir_all(&git_dir).unwrap();
    let loc = RepoLocation {
        workdir: dir.path().to_path_buf(),
        git_dir: git_dir.clone(),
        common_dir: git_dir,
        is_bare: false,
        repo_name: "repo".into(),
    };
    let runner = RecordingCliRunner::with_responses(vec![
        // 1. git stash push --include-untracked -m ...
        GitCliOutput {
            exit_code: 0,
            duration_ms: 1,
            stdout_lines: vec!["Saved working directory and index state".into()],
            stderr_lines: Vec::new(),
            index_lock_conflict: None,
        },
        // 2. git merge --ff-only -- feature/linear-chain
        GitCliOutput {
            exit_code: 0,
            duration_ms: 1,
            stdout_lines: vec!["Updating a1..b2".into(), "Fast-forward".into()],
            stderr_lines: Vec::new(),
            index_lock_conflict: None,
        },
        // 3. git stash pop --index fails due to existing untracked file (NOT merge conflict)
        GitCliOutput {
            exit_code: 1,
            duration_ms: 1,
            stdout_lines: vec!["linear_chain.txt already exists, no checkout".into()],
            stderr_lines: vec![
                "error: could not restore untracked files from stash".into(),
                "The stash entry is kept in case you need it again.".into(),
            ],
            index_lock_conflict: None,
        },
    ]);
    let ids = AtomicU64::new(1);
    let op = GitOp::Smart(Box::new(GitOp::Merge {
        rev: "feature/linear-chain".into(),
        options: MergeOptions {
            ff: jbgit_core::FastForward::FfOnly,
            ..MergeOptions::default()
        },
    }));
    let res = run_git_op(&runner, &loc, &ids, op, None, |_| {}).await;
    assert!(res.outcome.stash_kept, "stash must be marked kept");
    assert!(
        res.outcome.success,
        "main ff-only merge succeeded and stash restore had no conflicts"
    );
    assert_ne!(
        res.outcome.failure,
        Some(GitFailure::Conflicts),
        "untracked restore failure must not be misclassified as Conflicts"
    );
}

#[tokio::test]
async fn smart_merge_real_stash_restore_conflict_still_classifies_as_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let git_dir = dir.path().join(".git");
    std::fs::create_dir_all(&git_dir).unwrap();
    let loc = RepoLocation {
        workdir: dir.path().to_path_buf(),
        git_dir: git_dir.clone(),
        common_dir: git_dir,
        is_bare: false,
        repo_name: "repo".into(),
    };
    let runner = RecordingCliRunner::with_responses(vec![
        GitCliOutput {
            exit_code: 0,
            duration_ms: 1,
            stdout_lines: vec!["Saved working directory and index state".into()],
            stderr_lines: Vec::new(),
            index_lock_conflict: None,
        },
        GitCliOutput {
            exit_code: 0,
            duration_ms: 1,
            stdout_lines: vec!["Fast-forward".into()],
            stderr_lines: Vec::new(),
            index_lock_conflict: None,
        },
        GitCliOutput {
            exit_code: 1,
            duration_ms: 1,
            stdout_lines: vec![
                "Auto-merging app.rs".into(),
                "CONFLICT (content): Merge conflict in app.rs".into(),
            ],
            stderr_lines: vec!["The stash entry is kept in case you need it again.".into()],
            index_lock_conflict: None,
        },
    ]);
    let ids = AtomicU64::new(1);
    let op = GitOp::Smart(Box::new(GitOp::Merge {
        rev: "feature/linear-chain".into(),
        options: MergeOptions::default(),
    }));
    let res = run_git_op(&runner, &loc, &ids, op, None, |_| {}).await;
    assert!(res.outcome.stash_kept);
    assert!(!res.outcome.success);
    assert_eq!(res.outcome.failure, Some(GitFailure::Conflicts));
}

#[tokio::test]
async fn update_project_untracked_stash_restore_failure_is_not_classified_as_conflicts() {
    let before_refs = vec![
        format!(
            "refs/heads/main\t{}\trefs/remotes/origin/main\torigin/main\t*",
            oid(1)
        ),
        format!("refs/remotes/origin/main\t{}\t\t\t ", oid(1)),
    ];
    let fetched_refs = vec![
        format!(
            "refs/heads/main\t{}\trefs/remotes/origin/main\torigin/main\t*",
            oid(1)
        ),
        format!("refs/remotes/origin/main\t{}\t\t\t ", oid(2)),
    ];
    let runner = RecordingCliRunner::with_responses(vec![
        // 1. read_branch_refs (before)
        GitCliOutput {
            exit_code: 0,
            duration_ms: 1,
            stdout_lines: before_refs,
            stderr_lines: Vec::new(),
            index_lock_conflict: None,
        },
        // 2. git stash push --include-untracked -m ...
        GitCliOutput {
            exit_code: 0,
            duration_ms: 1,
            stdout_lines: vec!["Saved working directory and index state".into()],
            stderr_lines: Vec::new(),
            index_lock_conflict: None,
        },
        // 3. git fetch --all --prune
        GitCliOutput {
            exit_code: 0,
            duration_ms: 1,
            stdout_lines: Vec::new(),
            stderr_lines: Vec::new(),
            index_lock_conflict: None,
        },
        // 4. read_branch_refs (after fetch)
        GitCliOutput {
            exit_code: 0,
            duration_ms: 1,
            stdout_lines: fetched_refs,
            stderr_lines: Vec::new(),
            index_lock_conflict: None,
        },
        // 5. git merge --no-edit -- origin/main
        GitCliOutput {
            exit_code: 0,
            duration_ms: 1,
            stdout_lines: vec!["Fast-forward".into()],
            stderr_lines: Vec::new(),
            index_lock_conflict: None,
        },
        // 6. rev_parse_head (same oid avoids extra update-info log calls)
        GitCliOutput {
            exit_code: 0,
            duration_ms: 1,
            stdout_lines: vec![oid(1).to_string()],
            stderr_lines: Vec::new(),
            index_lock_conflict: None,
        },
        // 7. git stash pop --index fails due to untracked file collision (non-conflict)
        GitCliOutput {
            exit_code: 1,
            duration_ms: 1,
            stdout_lines: vec!["notes.txt already exists, no checkout".into()],
            stderr_lines: vec![
                "error: could not restore untracked files from stash".into(),
                "The stash entry is kept in case you need it again.".into(),
            ],
            index_lock_conflict: None,
        },
    ]);
    let ids = AtomicU64::new(1);
    let op = GitOp::UpdateProject {
        mode: Some(jbgit_core::UpdateMode::Merge),
        save_changes: true,
        update_other_branches: false,
        update_submodules: false,
    };
    let res = run_git_op(&runner, &dummy_loc(), &ids, op, None, |_| {}).await;
    assert!(res.outcome.stash_kept, "stash must be marked kept");
    assert!(
        res.outcome.success,
        "update succeeded and non-conflict stash restore failure must not fail as Conflicts"
    );
    assert_ne!(res.outcome.failure, Some(GitFailure::Conflicts));
}
