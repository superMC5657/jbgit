use super::*;
use std::fs;
use std::path::Path;

use git2::{IndexEntry, IndexTime, Repository};
use jbgit_core::{
    DiffContext, FileStatusKind, GIT_MODE_REGULAR, StageNodeKind, StageTarget, WhitespaceMode,
};

use crate::probe::RepoLocation;

#[test]
fn append_signoff_handles_plain_body_existing_trailers_and_duplicates() {
    // Plain subject -> blank line before Signed-off-by
    assert_eq!(
        append_signoff_if_needed("Fix crash", "Alice", "alice@example.com"),
        "Fix crash\n\nSigned-off-by: Alice <alice@example.com>\n"
    );

    // Single-line conventional commit looks like `Key: value` but has no preceding
    // blank line, so it must still get a blank line before Signed-off-by.
    assert_eq!(
        append_signoff_if_needed("feat: add signoff rule\n", "Alice", "alice@example.com"),
        "feat: add signoff rule\n\nSigned-off-by: Alice <alice@example.com>\n"
    );

    // Plain body paragraph -> blank line before Signed-off-by
    assert_eq!(
        append_signoff_if_needed(
            "Fix crash\n\nAvoids null deref in parser.\n",
            "Alice",
            "alice@example.com"
        ),
        "Fix crash\n\nAvoids null deref in parser.\n\nSigned-off-by: Alice <alice@example.com>\n"
    );

    // Existing `Co-authored-by:` trailer block -> appended directly on next line (no extra blank line)
    assert_eq!(
        append_signoff_if_needed(
            "Fix crash\n\nCo-authored-by: Bob <bob@example.com>\n",
            "Alice",
            "alice@example.com"
        ),
        "Fix crash\n\nCo-authored-by: Bob <bob@example.com>\nSigned-off-by: Alice <alice@example.com>\n"
    );

    // Multi-trailer block with body above -> single newline separator
    assert_eq!(
        append_signoff_if_needed(
            "Fix crash\n\nDetails here.\n\nCo-authored-by: Bob <bob@example.com>\nReviewed-by: Carol <carol@example.com>",
            "Alice",
            "alice@example.com"
        ),
        "Fix crash\n\nDetails here.\n\nCo-authored-by: Bob <bob@example.com>\nReviewed-by: Carol <carol@example.com>\nSigned-off-by: Alice <alice@example.com>\n"
    );

    // Identical Signed-off-by already present -> idempotent (unchanged)
    let already = "Fix crash\n\nSigned-off-by: Alice <alice@example.com>\n";
    assert_eq!(
        append_signoff_if_needed(already, "Alice", "alice@example.com"),
        already
    );

    // Different person's Signed-off-by -> appended directly on next line
    assert_eq!(
        append_signoff_if_needed(
            "Fix crash\n\nSigned-off-by: Bob <bob@example.com>\n",
            "Alice",
            "alice@example.com"
        ),
        "Fix crash\n\nSigned-off-by: Bob <bob@example.com>\nSigned-off-by: Alice <alice@example.com>\n"
    );
}

#[test]
fn crlf_pure_helpers_respect_autocrlf_binary_lfs_and_gitattributes() {
    // core.autocrlf handling
    assert!(autocrlf_prevents_crlf_warning(Some("true")));
    assert!(autocrlf_prevents_crlf_warning(Some("TRUE")));
    assert!(autocrlf_prevents_crlf_warning(Some("input")));
    assert!(!autocrlf_prevents_crlf_warning(Some("false")));
    assert!(!autocrlf_prevents_crlf_warning(Some("")));
    assert!(!autocrlf_prevents_crlf_warning(None));

    // bytes_contain_crlf_text detects CRLF text, skips LF-only, binary, and LFS pointers
    assert!(bytes_contain_crlf_text(b"hello\r\nworld\r\n"));
    assert!(!bytes_contain_crlf_text(b"hello\nworld\n"));
    assert!(!bytes_contain_crlf_text(b"binary\0payload\r\n"));
    let lfs_ptr = b"version https://git-lfs.github.com/spec/v1\r\noid sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\r\nsize 42\r\n";
    assert!(!bytes_contain_crlf_text(lfs_ptr));

    // gitattributes_handles_crlf skips files with explicit text/crlf/eol attributes
    assert!(gitattributes_handles_crlf(Some("auto"), None, None));
    assert!(gitattributes_handles_crlf(Some("set"), None, None));
    assert!(gitattributes_handles_crlf(Some("unset"), None, None));
    assert!(gitattributes_handles_crlf(None, Some("input"), None));
    assert!(gitattributes_handles_crlf(None, None, Some("crlf")));
    assert!(gitattributes_handles_crlf(None, None, Some("lf")));
    assert!(!gitattributes_handles_crlf(None, None, None));
    assert!(!gitattributes_handles_crlf(
        Some("unspecified"),
        Some("unspecified"),
        Some("unspecified"),
    ));
}

#[test]
fn build_commit_cli_args_handles_gpg_sign_three_states() {
    let base = CommitRequest {
        message: "feat: test".into(),
        run_hooks: true,
        ..Default::default()
    };
    let (auto_args, _) = build_commit_cli_args(&base);
    assert!(!auto_args.iter().any(|a| a == "-S" || a == "--no-gpg-sign"));

    let (force_on, _) = build_commit_cli_args(&CommitRequest {
        gpg_sign: Some(true),
        ..base.clone()
    });
    assert!(force_on.iter().any(|a| a == "-S"));
    assert!(!force_on.iter().any(|a| a == "--no-gpg-sign"));

    let (force_off, _) = build_commit_cli_args(&CommitRequest {
        gpg_sign: Some(false),
        ..base
    });
    assert!(force_off.iter().any(|a| a == "--no-gpg-sign"));
    assert!(!force_off.iter().any(|a| a == "-S"));
}

fn init_temp_repo() -> (tempfile::TempDir, RepoLocation) {
    let dir = tempfile::tempdir().unwrap();
    let git = crate::cli::require_git_executable().expect("git installed");
    let run = |args: &[&str]| {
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
    run(&["init"]);
    run(&["config", "user.name", "Test User"]);
    run(&["config", "user.email", "test@example.com"]);
    run(&["config", "core.autocrlf", "false"]);
    let git_dir = dir.path().join(".git");
    let loc = RepoLocation {
        workdir: dir.path().to_path_buf(),
        git_dir: git_dir.clone(),
        common_dir: git_dir,
        is_bare: false,
        repo_name: "test".into(),
    };
    (dir, loc)
}

fn run_git_in(dir: &Path, args: &[&str]) -> std::process::Output {
    let git = crate::cli::require_git_executable().expect("git installed");
    crate::cli::non_interactive_std_write_command(&git, Some(dir))
        .args(args)
        .output()
        .expect("git")
}

#[test]
fn undo_last_commit_refuses_detached_root_without_unlinking_head() {
    let (dir, loc) = init_temp_repo();
    fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    assert!(run_git_in(dir.path(), &["add", "a.txt"]).status.success());
    assert!(
        run_git_in(dir.path(), &["commit", "-m", "root"])
            .status
            .success()
    );
    assert!(
        run_git_in(dir.path(), &["checkout", "--detach", "HEAD"])
            .status
            .success()
    );

    let err = undo_last_commit_sync(&loc).expect_err("must refuse undoing detached root commit");
    assert!(
        err.to_string().contains("detached"),
        "unexpected error: {err}"
    );
    assert!(
        loc.git_dir.join("HEAD").is_file(),
        ".git/HEAD must NOT be unlinked"
    );
    Repository::open(&loc.git_dir).expect("repository must remain valid");
}

#[test]
fn apply_stage_buffer_propagates_clean_filter_failure() {
    let (dir, loc) = init_temp_repo();
    fs::write(
        dir.path().join(".gitattributes"),
        "*.secret filter=failfilt\n",
    )
    .unwrap();
    assert!(
        run_git_in(dir.path(), &["config", "filter.failfilt.clean", "false"])
            .status
            .success()
    );
    assert!(
        run_git_in(dir.path(), &["config", "filter.failfilt.required", "true"])
            .status
            .success()
    );
    fs::write(dir.path().join("cred.secret"), "plaintext-secret\n").unwrap();

    let err = apply_stage_buffer_sync(
        &loc,
        "cred.secret",
        b"plaintext-secret\n",
        GIT_MODE_REGULAR,
        false,
    )
    .expect_err("clean filter failure must propagate error instead of staging raw bytes");
    assert!(
        err.to_string().contains("hash-object"),
        "unexpected error: {err}"
    );

    let repo = Repository::open(&loc.git_dir).unwrap();
    let idx = repo.index().unwrap();
    assert!(
        idx.get_path(Path::new("cred.secret"), 0).is_none(),
        "failed clean filter must not leave unfiltered bytes in index"
    );
}

#[test]
fn whole_file_and_commit_staging_invoke_external_clean_filter() {
    let (dir, loc) = init_temp_repo();
    fs::write(dir.path().join(".gitattributes"), "*.clean filter=upper\n").unwrap();
    assert!(
        run_git_in(dir.path(), &["config", "filter.upper.clean", "tr a-z A-Z"])
            .status
            .success()
    );
    fs::write(dir.path().join("doc.clean"), "hello\n").unwrap();

    // 1. stage_targets_sync on file with clean filter.
    stage_targets_sync(
        &loc,
        &[StageTarget {
            path: "doc.clean".into(),
            old_path: None,
            group_kind: StageNodeKind::Untracked,
            status_kind: FileStatusKind::Untracked,
            is_submodule: false,
        }],
    )
    .expect("stage_targets_sync");

    let staged_1 = run_git_in(dir.path(), &["show", ":doc.clean"]);
    assert!(staged_1.status.success());
    assert_eq!(staged_1.stdout, b"HELLO\n");

    // Commit initial version, then test `stage_all_tracked_sync`.
    assert!(
        run_git_in(dir.path(), &["commit", "-m", "initial"])
            .status
            .success()
    );
    fs::write(dir.path().join("doc.clean"), "world\n").unwrap();
    stage_all_tracked_sync(&loc).expect("stage_all_tracked_sync");
    let staged_2 = run_git_in(dir.path(), &["show", ":doc.clean"]);
    assert!(staged_2.status.success());
    assert_eq!(staged_2.stdout, b"WORLD\n");

    // 3. Test `execute_commit_git2_sync` with `stage_all_tracked: true`.
    fs::write(dir.path().join("doc.clean"), "committed\n").unwrap();
    let outcome = execute_commit_git2_sync(
        &loc,
        &CommitRequest {
            message: "clean filter commit".into(),
            stage_all_tracked: true,
            ..Default::default()
        },
    )
    .expect("execute_commit_git2_sync");
    assert!(outcome.success);
    let committed = run_git_in(dir.path(), &["show", "HEAD:doc.clean"]);
    assert!(committed.status.success());
    assert_eq!(committed.stdout, b"COMMITTED\n");
}

#[test]
fn glob_metacharacter_paths_stage_unstage_and_discard_cleanly() {
    let (dir, loc) = init_temp_repo();
    let route_dir = dir.path().join("app").join("[id]");
    fs::create_dir_all(&route_dir).unwrap();
    let route_file = route_dir.join("page.tsx");
    fs::write(&route_file, "export const v = 1;\n").unwrap();

    // 1. Stage untracked directory `app/[id]` containing `[id]` glob metacharacters.
    stage_targets_sync(
        &loc,
        &[StageTarget {
            path: "app/[id]".into(),
            old_path: None,
            group_kind: StageNodeKind::Untracked,
            status_kind: FileStatusKind::Untracked,
            is_submodule: false,
        }],
    )
    .expect("stage dir with [id]");
    let repo = Repository::open(&loc.git_dir).unwrap();
    assert!(
        repo.index()
            .unwrap()
            .get_path(Path::new("app/[id]/page.tsx"), 0)
            .is_some(),
        "app/[id]/page.tsx must be staged when staging dir `app/[id]`"
    );

    // Commit v1, modify to v2, stage v2, then unstage via `unstage_targets_sync`.
    assert!(
        run_git_in(dir.path(), &["commit", "-m", "v1"])
            .status
            .success()
    );
    fs::write(&route_file, "export const v = 2;\n").unwrap();
    stage_targets_sync(
        &loc,
        &[StageTarget {
            path: "app/[id]/page.tsx".into(),
            old_path: None,
            group_kind: StageNodeKind::Unstaged,
            status_kind: FileStatusKind::Modified,
            is_submodule: false,
        }],
    )
    .expect("stage modified [id] file");
    assert_eq!(
        run_git_in(dir.path(), &["show", ":app/[id]/page.tsx"]).stdout,
        b"export const v = 2;\n"
    );

    unstage_targets_sync(
        &loc,
        &[StageTarget {
            path: "app/[id]/page.tsx".into(),
            old_path: None,
            group_kind: StageNodeKind::Staged,
            status_kind: FileStatusKind::Modified,
            is_submodule: false,
        }],
    )
    .expect("unstage [id] file");
    assert_eq!(
        run_git_in(dir.path(), &["show", ":app/[id]/page.tsx"]).stdout,
        b"export const v = 1;\n",
        "unstage must restore HEAD blob in index for `[id]` path"
    );

    // 3. Discard worktree change on `app/[id]/page.tsx`.
    discard_targets_sync(
        &loc,
        &[StageTarget {
            path: "app/[id]/page.tsx".into(),
            old_path: None,
            group_kind: StageNodeKind::Unstaged,
            status_kind: FileStatusKind::Modified,
            is_submodule: false,
        }],
    )
    .expect("discard [id] file");
    assert_eq!(
        fs::read_to_string(&route_file).unwrap(),
        "export const v = 1;\n",
        "discard must restore worktree file for `[id]` path"
    );
}

#[test]
fn stage_targets_preserves_index_on_metadata_error_but_stages_real_deletion() {
    let (dir, mut loc) = init_temp_repo();
    fs::write(dir.path().join("tracked"), "keep").unwrap();
    assert!(
        run_git_in(dir.path(), &["add", "--", "tracked"])
            .status
            .success()
    );
    let target = StageTarget {
        path: "tracked".into(),
        old_path: None,
        group_kind: StageNodeKind::Unstaged,
        status_kind: FileStatusKind::Deleted,
        is_submodule: false,
    };
    // Deterministic InvalidInput even on elevated CI runners. Keep the
    // git directory valid so the worker can read and write the real index.
    loc.workdir.push("invalid\0root");
    assert!(stage_targets_sync(&loc, std::slice::from_ref(&target)).is_err());
    assert_eq!(
        run_git_in(dir.path(), &["show", ":tracked"]).stdout,
        b"keep"
    );
    loc.workdir = dir.path().to_owned();
    fs::remove_file(dir.path().join("tracked")).unwrap();
    stage_targets_sync(&loc, &[target]).unwrap();
    assert!(
        !run_git_in(dir.path(), &["show", ":tracked"])
            .status
            .success()
    );
}

#[test]
fn discard_targets_restores_old_path_and_removes_new_path_on_unstaged_rename() {
    let (dir, loc) = init_temp_repo();
    fs::write(dir.path().join("old.rs"), "fn original() {}\n").unwrap();
    assert!(run_git_in(dir.path(), &["add", "old.rs"]).status.success());
    assert!(
        run_git_in(dir.path(), &["commit", "-m", "add old"])
            .status
            .success()
    );

    // Rename in worktree without staging.
    fs::rename(dir.path().join("old.rs"), dir.path().join("new.rs")).unwrap();
    assert!(!dir.path().join("old.rs").exists());
    assert!(dir.path().join("new.rs").exists());

    discard_targets_sync(
        &loc,
        &[StageTarget {
            path: "new.rs".into(),
            old_path: Some("old.rs".into()),
            group_kind: StageNodeKind::Unstaged,
            status_kind: FileStatusKind::Renamed,
            is_submodule: false,
        }],
    )
    .expect("discard unstaged rename");

    assert!(
        dir.path().join("old.rs").is_file(),
        "old.rs must be restored from index"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("old.rs")).unwrap(),
        "fn original() {}\n"
    );
    assert!(
        !dir.path().join("new.rs").exists(),
        "untracked rename target new.rs must be removed"
    );
}

#[test]
fn execute_commit_git2_validates_before_mutating_index() {
    let (dir, loc) = init_temp_repo();
    fs::write(dir.path().join("a.txt"), "a0\n").unwrap();
    fs::write(dir.path().join("b.txt"), "b0\n").unwrap();
    assert!(
        run_git_in(dir.path(), &["add", "a.txt", "b.txt"])
            .status
            .success()
    );
    assert!(
        run_git_in(dir.path(), &["commit", "-m", "base"])
            .status
            .success()
    );

    // Stage ONLY a.txt while leaving b.txt modified unstaged.
    fs::write(dir.path().join("a.txt"), "a1\n").unwrap();
    fs::write(dir.path().join("b.txt"), "b1\n").unwrap();
    assert!(run_git_in(dir.path(), &["add", "a.txt"]).status.success());

    // 1. Empty message must fail without staging b.txt.
    let err = execute_commit_git2_sync(
        &loc,
        &CommitRequest {
            message: "  \n# only comments\n".into(),
            stage_all_tracked: true,
            ..Default::default()
        },
    )
    .expect_err("empty commit message must fail");
    assert!(err.to_string().contains("empty commit message"));
    assert_eq!(
        run_git_in(dir.path(), &["show", ":b.txt"]).stdout,
        b"b0\n",
        "failed empty-message commit must not clobber partial staging"
    );

    // 2. Malformed author override must fail without staging b.txt.
    let err = execute_commit_git2_sync(
        &loc,
        &CommitRequest {
            message: "valid msg".into(),
            author_override: Some("bad-author-no-brackets".into()),
            stage_all_tracked: true,
            ..Default::default()
        },
    )
    .expect_err("malformed author override must fail");
    assert!(
        err.to_string().contains("author") || err.to_string().contains("Author"),
        "unexpected error: {err}"
    );
    assert_eq!(
        run_git_in(dir.path(), &["show", ":b.txt"]).stdout,
        b"b0\n",
        "failed author validation must not clobber partial staging"
    );
}

#[test]
fn find_index_to_workdir_rename_target_respects_stale_epoch_token() {
    let (dir, loc) = init_temp_repo();
    let content = "line 1\nline 2\nline 3\nline 4\n";
    fs::write(dir.path().join("orig.txt"), content).unwrap();
    assert!(
        run_git_in(dir.path(), &["add", "orig.txt"])
            .status
            .success()
    );
    fs::rename(dir.path().join("orig.txt"), dir.path().join("moved.txt")).unwrap();

    let repo = Repository::open(&loc.git_dir).unwrap();
    let tracker = jbgit_core::RequestEpoch::new();
    let fresh = tracker.issue();
    assert_eq!(
        find_index_to_workdir_rename_target(&repo, "orig.txt", &fresh).as_deref(),
        Some("moved.txt")
    );

    let _newer = tracker.issue();
    assert!(
        find_index_to_workdir_rename_target(&repo, "orig.txt", &fresh).is_none(),
        "stale EpochToken must short-circuit untracked rename scan"
    );
}

/// Commits `count` index/`HEAD` entries through `git2` (all sharing one blob,
/// no worktree files), which keeps 3,000+ entry fixtures fast on Windows.
fn commit_many_files(loc: &RepoLocation, count: usize) {
    let repo = Repository::open(&loc.git_dir).unwrap();
    let mut index = repo.index().unwrap();
    for i in 0..count {
        let entry = IndexEntry {
            ctime: IndexTime::new(0, 0),
            mtime: IndexTime::new(0, 0),
            dev: 0,
            ino: 0,
            mode: GIT_MODE_REGULAR,
            uid: 0,
            gid: 0,
            file_size: 0,
            id: git2::Oid::ZERO_SHA1,
            flags: 0,
            flags_extended: 0,
            path: format!("f{i:05}.txt").into_bytes(),
        };
        index.add_frombuffer(&entry, b"shared body\n").unwrap();
    }
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let sig = git2::Signature::now("Test", "test@example.com").unwrap();
    repo.commit(Some("HEAD"), &sig, &sig, "many files", &tree, &[])
        .unwrap();
}

fn unstaged_key(path: &str) -> StageDiffKey {
    StageDiffKey {
        path: path.into(),
        old_path: None,
        side: StageDiffSide::Unstaged,
        context: DiffContext::Three,
        whitespace: WhitespaceMode::Default,
    }
}

fn head_to_index_scans() -> usize {
    HEAD_TO_INDEX_SOURCE_SCANS.with(std::cell::Cell::get)
}

#[test]
fn bulk_unstage_preserves_unselected_entries_and_restores_only_selected_subtree() {
    let (dir, loc) = init_temp_repo();
    fs::create_dir(dir.path().join("sub")).unwrap();
    fs::write(dir.path().join("sub/old"), "base").unwrap();
    assert!(
        run_git_in(dir.path(), &["add", "--", "sub"])
            .status
            .success()
    );
    assert!(
        run_git_in(dir.path(), &["commit", "-m", "base"])
            .status
            .success()
    );
    let repo = Repository::open(&loc.git_dir).unwrap();
    let mut index = repo.index().unwrap();
    let mut entry = index.get_path(Path::new("sub/old"), 0).unwrap();
    index.remove_path(Path::new("sub/old")).unwrap();
    let target = |path: String| StageTarget {
        path,
        old_path: None,
        group_kind: StageNodeKind::Staged,
        status_kind: FileStatusKind::Added,
        is_submodule: false,
    };
    const COUNT: usize = 20_000;
    let mut targets = vec![target("sub/".into()), target("sub/new".into())];
    for path in ["sub/new", "sub-other"] {
        entry.path = path.as_bytes().to_vec();
        index.add(&entry).unwrap();
    }
    for i in 0..COUNT {
        let path = format!("batch/{i:05}");
        entry.path = path.as_bytes().to_vec();
        index.add(&entry).unwrap();
        if i % 2 == 0 {
            targets.push(target(path));
        }
    }
    index.write().unwrap();
    let start = std::time::Instant::now();
    unstage_targets_sync(&loc, &targets).unwrap();
    let elapsed = start.elapsed();
    eprintln!("bulk unstage ({} files): {elapsed:?}", COUNT / 2);
    // Generous debug/CI budget. A full scan per selected path would
    // decode roughly 150 million entries for this fixture.
    assert!(elapsed < std::time::Duration::from_secs(15), "{elapsed:?}");
    index.read(true).unwrap();
    assert_eq!(index.len(), COUNT / 2 + 2);
    assert!(index.get_path(Path::new("sub/old"), 0).is_some());
    assert!(index.get_path(Path::new("sub-other"), 0).is_some());
    assert!(index.get_path(Path::new("sub/new"), 0).is_none());
    for i in 0..COUNT {
        assert_eq!(
            index
                .get_path(Path::new(&format!("batch/{i:05}")), 0)
                .is_some(),
            i % 2 == 1
        );
    }
}

#[test]
fn untracked_file_diff_skips_repo_wide_head_to_index_copy_scan() {
    let (dir, loc) = init_temp_repo();
    commit_many_files(&loc, 3_000);
    fs::write(dir.path().join("untracked.txt"), "brand new\n").unwrap();
    let tracker = jbgit_core::RequestEpoch::new();
    let token = tracker.issue();

    let before = head_to_index_scans();
    let started = std::time::Instant::now();
    let diff = load_stage_file_diff_sync(&loc, &unstaged_key("untracked.txt"), &token)
        .expect("untracked diff loads");
    let elapsed = started.elapsed();
    assert_eq!(
        head_to_index_scans(),
        before,
        "untracked file must not trigger the HEAD -> index similarity scan"
    );
    assert!(!diff.vcs_exists && !diff.staged_exists && diff.local_exists);
    assert_eq!(diff.local_bytes, b"brand new\n");
    eprintln!("untracked stage diff on 3000-file repo: {elapsed:?}");

    // A staged add that is edited again in the worktree still probes for its
    // `HEAD` source (it may be a staged copy/rename target).
    fs::write(dir.path().join("added.txt"), "file 7 line 0\n").unwrap();
    assert!(
        run_git_in(dir.path(), &["add", "added.txt"])
            .status
            .success()
    );
    fs::write(dir.path().join("added.txt"), "file 7 line 0\nedited\n").unwrap();
    let before = head_to_index_scans();
    let diff = load_stage_file_diff_sync(&loc, &unstaged_key("added.txt"), &token)
        .expect("staged-added diff loads");
    assert_eq!(head_to_index_scans(), before + 1);
    assert!(diff.staged_exists && diff.local_exists);
}
