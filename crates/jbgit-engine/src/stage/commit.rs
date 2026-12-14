use std::fs;
use std::path::Path;

use git2::{
    Commit, DiffFindOptions, Repository, RepositoryState as Git2State, ResetType, Signature,
};
use jbgit_core::{AmendCommitPreview, EpochToken, FileChange, FileStatusKind, Oid};

use crate::error::EngineError;
use crate::pool::{delta_to_kind, with_thread_repo};
use crate::probe::{RepoLocation, to_core_oid};

use super::*;

pub(crate) fn load_amend_preview_sync(
    location: &RepoLocation,
    token: &EpochToken,
) -> Result<Option<AmendCommitPreview>, EngineError> {
    with_thread_repo(&location.git_dir, |repo| {
        if token.is_stale() {
            return Err(EngineError::Cancelled);
        }
        let Ok(head) = repo.head() else {
            return Ok(None);
        };
        let Ok(commit) = head.peel_to_commit() else {
            return Ok(None);
        };
        let oid = to_core_oid(commit.id());
        let short_sha = oid.short();
        let message = String::from_utf8_lossy(commit.message_bytes())
            .trim_end_matches('\n')
            .to_string();

        let base = commit.parent(0).ok().and_then(|p| p.tree().ok());
        let target = commit.tree()?;
        let mut diff = repo.diff_tree_to_tree(base.as_ref(), Some(&target), None)?;
        if token.is_stale() {
            return Err(EngineError::Cancelled);
        }
        diff.find_similar(Some(DiffFindOptions::new().renames(true)))?;
        if token.is_stale() {
            return Err(EngineError::Cancelled);
        }

        let workdir = repo.workdir();
        let mut files = Vec::new();
        for (idx, delta) in diff.deltas().enumerate() {
            // Each delta stats the working tree; bail out early when superseded.
            if idx % 64 == 63 && token.is_stale() {
                return Err(EngineError::Cancelled);
            }
            let Some(kind) = delta_to_kind(delta.status()) else {
                continue;
            };
            let path = delta
                .new_file()
                .path()
                .or_else(|| delta.old_file().path())
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            let old_path = delta
                .old_file()
                .path()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .filter(|o| {
                    matches!(kind, FileStatusKind::Renamed | FileStatusKind::Copied) && *o != path
                });
            let exists_in_workdir = workdir.is_some_and(|w| w.join(&path).is_file());
            let opt_core = |id: git2::Oid| (!id.is_zero()).then(|| to_core_oid(id));
            files.push(FileChange {
                path,
                old_path,
                kind,
                additions: 0,
                deletions: 0,
                is_binary: delta.flags().is_binary(),
                exists_in_workdir,
                old_oid: opt_core(delta.old_file().id()),
                new_oid: opt_core(delta.new_file().id()),
            });
        }

        Ok(Some(AmendCommitPreview {
            short_sha,
            message,
            files,
        }))
    })
}

/// Returns `true` when the repository is in any non-clean sequencer/merge state
/// (`Merge`, `CherryPick`, `Revert`, `Rebase*`, `MERGE_HEAD`, `CHERRY_PICK_HEAD`,
/// `REVERT_HEAD`, `SQUASH_MSG`) where `git commit` CLI must be used instead of `git2`.
pub(crate) fn is_commit_sequencer_active(repo: &Repository, git_dir: &Path) -> bool {
    repo.state() != Git2State::Clean
        || git_dir.join("MERGE_HEAD").exists()
        || git_dir.join("CHERRY_PICK_HEAD").exists()
        || git_dir.join("REVERT_HEAD").exists()
        || git_dir.join("SQUASH_MSG").exists()
        || git_dir.join("rebase-merge").is_dir()
        || git_dir.join("rebase-apply").is_dir()
}

fn expand_git_config_path(raw: &str, workdir: &Path) -> std::path::PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
        && let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    {
        return std::path::PathBuf::from(home).join(rest);
    }
    let pb = std::path::PathBuf::from(trimmed);
    if pb.is_absolute() {
        pb
    } else {
        workdir.join(pb)
    }
}

fn read_small_text_file(path: &Path) -> Option<String> {
    const MAX_TEMPLATE_BYTES: u64 = 128 * 1024;
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_TEMPLATE_BYTES {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim_end_matches('\n').to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

pub fn probe_commit_precheck_sync(location: &RepoLocation) -> CommitPrecheckInfo {
    with_thread_repo(&location.git_dir, |repo| {
        let cfg = repo.config().ok();
        let user_name = cfg
            .as_ref()
            .and_then(|c| c.get_string("user.name").ok())
            .filter(|s| !s.trim().is_empty());
        let user_email = cfg
            .as_ref()
            .and_then(|c| c.get_string("user.email").ok())
            .filter(|s| !s.trim().is_empty());
        let gpg_sign = cfg
            .as_ref()
            .and_then(|c| c.get_bool("commit.gpgsign").ok())
            .unwrap_or(false);
        let comment_char = jbgit_core::parse_comment_char(
            cfg.as_ref()
                .and_then(|c| c.get_string("core.commentChar").ok())
                .as_deref(),
        );
        let commit_template = cfg
            .as_ref()
            .and_then(|c| c.get_string("commit.template").ok())
            .filter(|s| !s.trim().is_empty())
            .and_then(|p| read_small_text_file(&expand_git_config_path(&p, &location.workdir)));
        let prepared_message = read_small_text_file(&location.git_dir.join("MERGE_MSG"))
            .or_else(|| read_small_text_file(&location.git_dir.join("SQUASH_MSG")));
        let has_sequencer_state = is_commit_sequencer_active(repo, &location.git_dir);

        let hooks_dir = cfg
            .as_ref()
            .and_then(|c| c.get_string("core.hooksPath").ok())
            .filter(|s| !s.trim().is_empty())
            .map(|p| expand_git_config_path(&p, &location.workdir))
            .unwrap_or_else(|| location.common_dir.join("hooks"));

        let has_hook = |name: &str| -> bool {
            let p = hooks_dir.join(name);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                p.is_file()
                    && fs::metadata(&p)
                        .map(|m| m.permissions().mode() & 0o111 != 0)
                        .unwrap_or(false)
            }
            #[cfg(not(unix))]
            {
                p.is_file()
            }
        };

        let has_commit_hooks = has_hook("pre-commit")
            || has_hook("prepare-commit-msg")
            || has_hook("commit-msg")
            || has_hook("post-commit");

        let has_remote = repo.remotes().map(|r| !r.is_empty()).unwrap_or(false);

        Ok(CommitPrecheckInfo {
            has_commit_hooks,
            gpg_sign,
            has_sequencer_state,
            user_name,
            user_email,
            has_remote,
            comment_char,
            commit_template,
            prepared_message,
        })
    })
    .unwrap_or_default()
}

fn parse_author_override<'a>(
    spec: &str,
    fallback_time: git2::Time,
) -> Result<Signature<'a>, EngineError> {
    let trimmed = spec.trim();
    if let (Some(lt), Some(gt)) = (trimmed.rfind('<'), trimmed.rfind('>'))
        && lt < gt
    {
        let name = trimmed[..lt].trim();
        let email = trimmed[lt + 1..gt].trim();
        if !name.is_empty() && !email.is_empty() {
            return Signature::new(name, email, &fallback_time).map_err(EngineError::from);
        }
    }
    Err(EngineError::Other(format!(
        "Invalid author format '{trimmed}', expected 'Name <email>'"
    )))
}

fn is_trailer_line(line: &str) -> bool {
    let trimmed = line.trim_end();
    if let Some((key, rest)) = trimmed.split_once(':') {
        !key.is_empty()
            && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && (rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t'))
    } else {
        trimmed.starts_with("(cherry picked from commit ") && trimmed.ends_with(')')
    }
}

fn ends_with_trailer_block(body: &str) -> bool {
    let lines: Vec<&str> = body
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let Some(last_non_empty) = lines.iter().rposition(|l| !l.trim().is_empty()) else {
        return false;
    };
    // Git only treats a trailing block as trailers when separated from the subject/body
    // by at least one blank line (so single-line `feat: foo` subjects still get `\n\n`).
    let Some(blank_idx) = lines[..last_non_empty]
        .iter()
        .rposition(|l| l.trim().is_empty())
    else {
        return false;
    };
    let mut saw_trailer = false;
    for line in &lines[blank_idx + 1..=last_non_empty] {
        if is_trailer_line(line) {
            saw_trailer = true;
        } else if saw_trailer && (line.starts_with(' ') || line.starts_with('\t')) {
            continue;
        } else {
            return false;
        }
    }
    saw_trailer
}

pub(crate) fn append_signoff_if_needed(message: &str, name: &str, email: &str) -> String {
    let trailer = format!("Signed-off-by: {name} <{email}>");
    if message.lines().any(|l| l.trim() == trailer) {
        return message.to_string();
    }
    let out = message.trim_end_matches(['\r', '\n']);
    if out.is_empty() {
        return format!("{trailer}\n");
    }
    let mut trimmed_lines: Vec<&str> = out.split('\n').collect();
    while trimmed_lines.last().is_some_and(|l| l.trim().is_empty()) {
        trimmed_lines.pop();
    }
    let body = trimmed_lines.join("\n");
    if body.is_empty() {
        return format!("{trailer}\n");
    }
    if ends_with_trailer_block(&body) {
        format!("{body}\n{trailer}\n")
    } else {
        format!("{body}\n\n{trailer}\n")
    }
}

pub(super) struct CommitInputs<'repo> {
    committer: Signature<'repo>,
    author: Signature<'repo>,
    msg: String,
    amend_head: Option<Commit<'repo>>,
}

fn commit_inputs<'repo>(
    repo: &'repo Repository,
    req: &CommitRequest,
) -> Result<CommitInputs<'repo>, EngineError> {
    let committer = repo
        .signature()
        .map_err(|_| EngineError::Other("Git user.name / user.email not configured".to_string()))?;
    let author = match &req.author_override {
        Some(a) if !a.trim().is_empty() => parse_author_override(a, committer.when())?,
        _ => committer.clone(),
    };

    let comment_char = jbgit_core::parse_comment_char(
        repo.config()
            .ok()
            .and_then(|c| c.get_string("core.commentChar").ok())
            .as_deref(),
    );
    let mut msg = jbgit_core::strip_commit_comments(&req.message, comment_char);
    if msg.trim().is_empty() {
        return Err(EngineError::Other(
            "Aborting commit due to empty commit message.".to_string(),
        ));
    }
    if req.signoff {
        let name = committer.name().unwrap_or("Unknown");
        let email = committer.email().unwrap_or("");
        msg = append_signoff_if_needed(&msg, name, email);
    }

    let amend_head = if req.amend {
        Some(repo.head()?.peel_to_commit()?)
    } else {
        None
    };

    Ok(CommitInputs {
        committer,
        author,
        msg,
        amend_head,
    })
}

pub(crate) fn validate_commit_inputs(
    location: &RepoLocation,
    req: &CommitRequest,
) -> Result<(), EngineError> {
    let repo = Repository::open(&location.git_dir)?;
    commit_inputs(&repo, req)?;
    Ok(())
}

pub(crate) fn prepare_commit_index(
    location: &RepoLocation,
    repo: &Repository,
    req: &CommitRequest,
) -> Result<PrivateIndex, EngineError> {
    let private = PrivateIndex::acquire(location)?;
    if req.stage_all_tracked || req.fix_autocrlf {
        let mut index = git2::Index::open(&private.path)?;
        repo.set_index(&mut index)?;
        if req.stage_all_tracked {
            update_tracked_index(location, repo, Some(&private.path))?;
        }
        if req.fix_autocrlf {
            renormalize_staged_crlf_entries_sync(location, repo)?;
        }
    }
    Ok(private)
}

/// HEAD has already advanced. Preserve the only recoverable copy and
/// report a warning on the successful commit, never a retryable failure.
fn publish_commit_index(mut index: PrivateIndex, location: &RepoLocation) -> Option<String> {
    let err = index.publish(location).err()?;
    index.dir.disable_cleanup(true);
    Some(format!(
        "Commit created. Index publication failed ({err}). Recovery index: {}",
        index.path.display()
    ))
}

/// Fast-path commit using `git2` (used only in Clean repository state when no commit
/// hooks or GPG signing are active).
pub(crate) fn execute_commit_git2_sync(
    location: &RepoLocation,
    req: &CommitRequest,
) -> Result<CommitOutcome, EngineError> {
    let repo = &Repository::open(&location.git_dir)?;
    if is_commit_sequencer_active(repo, &location.git_dir) {
        return Err(EngineError::Other(
                "Active merge/rebase/cherry-pick/revert sequencer state requires native git CLI commit."
                    .to_string(),
            ));
    }

    let CommitInputs {
        committer,
        author,
        msg,
        amend_head,
    } = commit_inputs(repo, req)?;
    let lock = if req.stage_all_tracked || req.fix_autocrlf {
        Some(prepare_commit_index(location, repo, req)?)
    } else {
        None
    };
    let mut index = repo.index()?;
    index.read(true)?;
    let tree_oid = index.write_tree()?;
    let tree = repo.find_tree(tree_oid)?;

    let oid = if let Some(head_commit) = amend_head {
        let amend_author = if req
            .author_override
            .as_ref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            author
        } else {
            head_commit.author().to_owned()
        };
        head_commit.amend(
            Some("HEAD"),
            Some(&amend_author),
            Some(&committer),
            None,
            Some(&msg),
            Some(&tree),
        )?
    } else {
        let parent_commits: Vec<Commit<'_>> = match repo.head() {
            Ok(h) => vec![h.peel_to_commit()?],
            Err(e) if e.code() == git2::ErrorCode::UnbornBranch => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        if !req.allow_empty
            && let Some(parent) = parent_commits.first()
            && parent.tree_id() == tree_oid
        {
            return Err(EngineError::Other(
                    "Nothing to commit (index matches HEAD). Enable --allow-empty to create an empty commit."
                        .to_string(),
                ));
        }
        let parent_refs: Vec<&Commit<'_>> = parent_commits.iter().collect();
        repo.commit(Some("HEAD"), &author, &committer, &msg, &tree, &parent_refs)?
    };

    let warning = lock.and_then(|lock| publish_commit_index(lock, location));
    let core_oid = to_core_oid(oid);
    let short = core_oid.short();
    Ok(CommitOutcome {
        success: true,
        commit_oid: Some(core_oid),
        short_sha: Some(short.clone()),
        summary: if req.amend {
            format!("Amended commit {short}")
        } else {
            format!("Committed {short}")
        },
        and_push: req.and_push && warning.is_none(),
        error_output: warning,
        preserved_message: None,
    })
}

/// Builds CLI arguments for `git commit --file=- --cleanup=strip` when hooks,
/// GPG signing, or sequencer state are active.
pub(crate) fn build_commit_cli_args(req: &CommitRequest) -> (Vec<String>, Vec<u8>) {
    let mut args = vec![
        "commit".to_string(),
        "--file=-".to_string(),
        "--cleanup=strip".to_string(),
    ];
    if req.amend {
        args.push("--amend".to_string());
    }
    if req.signoff {
        args.push("--signoff".to_string());
    }
    if !req.run_hooks {
        args.push("--no-verify".to_string());
    }
    if req.allow_empty {
        args.push("--allow-empty".to_string());
    }
    match req.gpg_sign {
        Some(true) => args.push("-S".to_string()),
        Some(false) => args.push("--no-gpg-sign".to_string()),
        None => {}
    }
    if let Some(author) = &req.author_override
        && !author.trim().is_empty()
    {
        args.push(format!("--author={}", author.trim()));
    }
    (args, req.message.as_bytes().to_vec())
}

/// Executes a CLI commit (`hooks` or `gpg_sign`) through [`crate::cli::GitCliRunner`],
/// returning both the [`CommitOutcome`] and any detected `index.lock` conflict.
pub(crate) async fn execute_commit_cli_async<R, F>(
    cli: &R,
    loc: &RepoLocation,
    id: u64,
    request: CommitRequest,
    (mut lock, old_head): (PrivateIndex, Option<Oid>),
    on_cli: F,
) -> (CommitOutcome, Option<crate::cli::IndexLockConflict>)
where
    R: crate::cli::GitCliRunner,
    F: Fn(crate::cli::CliStreamEvent) + Send + Sync,
{
    let (args, stdin_payload) = build_commit_cli_args(&request);
    let env = [(
        "GIT_INDEX_FILE".to_owned(),
        lock.path.to_string_lossy().into_owned(),
    )];
    let res = cli
        .execute_boxed(
            crate::cli::CliCommand {
                id,
                workdir: &loc.workdir,
                git_dir: &loc.git_dir,
                args: &args,
                stdin_payload: Some(&stdin_payload),
                is_read_only: false,
                env: &env,
            },
            &on_cli,
        )
        .await;

    // A hook can hang *after* git has advanced HEAD. On an interrupted
    // command never publish a possibly half-written index or invite retry.
    let git_dir = loc.git_dir.clone();
    let interrupted = res.is_err();
    let index_path = lock.path.clone();
    let amend = request.amend;
    let (oid, matches_commit) = tokio::task::spawn_blocking(move || {
        let repo = Repository::open(git_dir).ok()?;
        let head = repo.head().ok()?.peel_to_commit().ok()?;
        let oid = to_core_oid(head.id());
        // Another Git process can move HEAD while a pre-commit hook waits.
        // Never attribute such a move to this request on the OID alone.
        let matches = || -> Option<bool> {
            let parent_match = if amend {
                let old = repo
                    .find_commit(git2::Oid::from_str(&old_head?.to_string()).ok()?)
                    .ok()?;
                head.parent_ids().eq(old.parent_ids())
            } else {
                head.parent_ids().next().map(to_core_oid) == old_head
            };
            let index = git2::Index::open(&index_path).ok()?;
            let tree = head.tree().ok()?;
            let diff = repo
                .diff_tree_to_index(Some(&tree), Some(&index), None)
                .ok()?;
            Some(parent_match && diff.deltas().len() == 0)
        };
        Some((
            Some(oid),
            interrupted && Some(oid) != old_head && matches() == Some(true),
        ))
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default();
    if let Err(e) = &res
        && let Some(new_oid) = oid
        && oid != old_head
    {
        lock.dir.disable_cleanup(true);
        if !matches_commit {
            return (
                CommitOutcome {
                    success: false,
                    commit_oid: None,
                    short_sha: None,
                    and_push: false,
                    summary: "HEAD changed. Check the repository before retrying.".into(),
                    error_output: Some(format!(
                        "{e}. Could not confirm this commit. Recovery index: {}",
                        lock.path.display()
                    )),
                    preserved_message: Some(request.message),
                },
                None,
            );
        }
        return (
            CommitOutcome {
                success: true,
                commit_oid: oid,
                short_sha: Some(new_oid.short()),
                summary: format!(
                    "HEAD changed to {} while Git was interrupted",
                    new_oid.short()
                ),
                error_output: Some(format!(
                    "{e}. Check HEAD and the recovery index: {}",
                    lock.path.display()
                )),
                and_push: false,
                preserved_message: None,
            },
            None,
        );
    }
    match res {
        Ok(out) if out.exit_code == 0 => {
            let warning = publish_commit_index(lock, loc);
            let short = oid.map(|o| o.short());
            let label = short.clone().unwrap_or_default();
            (
                CommitOutcome {
                    success: true,
                    commit_oid: oid,
                    short_sha: short,
                    summary: if request.amend {
                        format!("Amended commit {label}")
                    } else {
                        format!("Committed {label}")
                    },
                    and_push: request.and_push && warning.is_none(),
                    error_output: warning,
                    preserved_message: None,
                },
                None,
            )
        }
        Ok(out) => {
            // The private path expires here. Never replay the raw command
            // against the real index on a lock conflict.
            let index_lock = None;
            let mut combined = out.stderr_lines.clone();
            if combined.is_empty() {
                combined = out.stdout_lines;
            } else if !out.stdout_lines.is_empty() {
                combined.extend(out.stdout_lines);
            }
            (
                CommitOutcome {
                    success: false,
                    commit_oid: None,
                    short_sha: None,
                    summary: format!("Commit failed (exit {})", out.exit_code),
                    error_output: Some(combined.join("\n")),
                    and_push: false,
                    preserved_message: Some(request.message),
                },
                index_lock,
            )
        }
        Err(e) => (
            CommitOutcome {
                success: false,
                commit_oid: None,
                short_sha: None,
                summary: "Commit failed".to_string(),
                error_output: Some(e.to_string()),
                and_push: false,
                preserved_message: Some(request.message),
            },
            None,
        ),
    }
}

/// Soft-resets `HEAD` back to `HEAD~1` (`Git.Uncommit`), preserving all changes in Index.
pub(crate) fn undo_last_commit_sync(location: &RepoLocation) -> Result<String, EngineError> {
    with_thread_repo(&location.git_dir, |repo| {
        let head = repo.head()?;
        let commit = head.peel_to_commit()?;
        let msg = String::from_utf8_lossy(commit.message_bytes())
            .trim_end_matches('\n')
            .to_string();
        if commit.parent_count() > 0 {
            let parent = commit.parent(0)?;
            repo.reset(parent.as_object(), ResetType::Soft, None)?;
        } else {
            if !head.is_branch() || repo.head_detached().unwrap_or(false) {
                return Err(EngineError::Other(
                    "Cannot undo a root commit while HEAD is detached".to_string(),
                ));
            }
            // Root commit on a branch: delete the branch ref so HEAD becomes unborn again.
            if let Ok(target_name) = head.name()
                && target_name.starts_with("refs/heads/")
                && let Ok(mut reference) = repo.find_reference(target_name)
            {
                reference.delete()?;
            }
        }
        Ok(msg)
    })
}
