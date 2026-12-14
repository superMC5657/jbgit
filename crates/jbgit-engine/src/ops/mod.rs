//! Unified [`GitOp`] CLI compiler and executor.
//!
//! Translates pure declarative [`jbgit_core::GitOp`] domain intents into one or
//! more `git` CLI invocations (including `--pathspec-from-file` for large path
//! sets, **Smart Operation Saver** stash/restore wrapping, and editor-free
//! interactive rebase) and runs them through the [`GitCliRunner`] seam.

mod branch_refs;
mod compile;
mod conflict_plan;
mod patch;
mod update_project;
mod worktreeinclude;

use branch_refs::*;
use compile::*;
use worktreeinclude::*;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use jbgit_core::{
    GitFailure, GitOp, GitOpOutcome, Oid, OngoingKind, OngoingStep, classify_failure, render_todo,
};

use crate::askpass::AskpassEnv;
use crate::cli::{
    CliCommand, CliStreamEvent, GitCliRunner, IndexLockConflict, prepare_pathspec_args,
};
use crate::probe::RepoLocation;

/// Console ids for operation steps live far above UI-allocated ids.
pub const OP_CONSOLE_ID_BASE: u64 = 1 << 40;

/// Upper bound of commits listed in an [`UpdateInfo`] (Log range filter payload).
pub(crate) const UPDATE_INFO_COMMIT_CAP: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct CompiledStep {
    pub args: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    pub env: Vec<(String, String)>,
}

impl CompiledStep {
    fn new<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            args: args.into_iter().map(Into::into).collect(),
            stdin: None,
            env: Vec::new(),
        }
    }

    fn with_pathspecs(base_args: Vec<String>, paths: &[String]) -> Self {
        let (args, stdin) = prepare_pathspec_args(base_args, paths);
        Self {
            args,
            stdin,
            env: Vec::new(),
        }
    }

    fn with_stdin(mut self, stdin: Vec<u8>) -> Self {
        self.stdin = Some(stdin);
        self
    }

    fn with_env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.to_string(), value.to_string()));
        self
    }
}

/// Outcome of running a [`GitOp`] plus any detected `index.lock` conflict for retry UI.
pub(crate) struct GitOpRunResult {
    pub outcome: GitOpOutcome,
    pub index_lock: Option<IndexLockConflict>,
}

struct StepResult {
    exit_code: i32,
    stdout: Vec<String>,
    stderr: Vec<String>,
    index_lock: Option<IndexLockConflict>,
}

impl StepResult {
    fn ok(&self) -> bool {
        self.exit_code == 0
    }

    fn all_lines(&self) -> Vec<String> {
        let mut v = self.stderr.clone();
        v.extend(self.stdout.iter().cloned());
        v
    }
}

/// Whether a compiled step talks to a remote (and may need credentials).
pub(crate) fn is_network_step(args: &[String]) -> bool {
    matches!(
        args.first().map(String::as_str),
        Some("fetch" | "pull" | "push" | "ls-remote" | "submodule")
    )
}

/// Runs `op` to completion through [`GitCliRunner`] and reports both the
/// classified [`GitOpOutcome`] and any `index.lock` conflict.
///
/// `askpass` (when set) is added to the environment of network steps only
/// (`fetch` / `pull` / `push` / `ls-remote` / `submodule`), so credential
/// prompts reach the TUI; local commands never see it.
pub(crate) async fn run_git_op<R, F>(
    cli: &R,
    loc: &RepoLocation,
    ids: &AtomicU64,
    op: GitOp,
    askpass: Option<&AskpassEnv>,
    on_cli: F,
) -> GitOpRunResult
where
    R: GitCliRunner,
    F: Fn(CliStreamEvent) + Send + Sync,
{
    let askpass_vars = if op.is_network() {
        askpass.map(AskpassEnv::vars).unwrap_or_default()
    } else {
        Vec::new()
    };
    let runner = Runner {
        cli,
        loc,
        ids,
        askpass_vars: &askpass_vars,
        on_cli: &on_cli,
    };
    match op {
        GitOp::Smart(inner) => runner.run_smart(*inner).await,
        other => runner.run_plain(other).await,
    }
}

struct Runner<'a, R: GitCliRunner> {
    cli: &'a R,
    loc: &'a RepoLocation,
    ids: &'a AtomicU64,
    askpass_vars: &'a [(String, String)],
    on_cli: &'a (dyn Fn(CliStreamEvent) + Send + Sync),
}

impl<R: GitCliRunner> Runner<'_, R> {
    async fn step(&self, step: &CompiledStep, read_only: bool) -> StepResult {
        let id = OP_CONSOLE_ID_BASE + self.ids.fetch_add(1, Ordering::Relaxed);
        let with_askpass;
        let env: &[(String, String)] =
            if !self.askpass_vars.is_empty() && is_network_step(&step.args) {
                with_askpass = step
                    .env
                    .iter()
                    .chain(self.askpass_vars.iter())
                    .cloned()
                    .collect::<Vec<_>>();
                &with_askpass
            } else {
                &step.env
            };
        let res = self
            .cli
            .execute_boxed(
                CliCommand {
                    id,
                    workdir: &self.loc.workdir,
                    git_dir: &self.loc.git_dir,
                    args: &step.args,
                    stdin_payload: step.stdin.as_deref(),
                    is_read_only: read_only,
                    env,
                },
                self.on_cli,
            )
            .await;
        match res {
            Ok(out) => {
                let index_lock =
                    out.index_lock_conflict
                        .map(|(lock_path, message)| IndexLockConflict {
                            lock_path,
                            message,
                            retry_args: step.args.clone(),
                            retry_stdin: step.stdin.clone(),
                            retry_env: env.to_vec(),
                            retry_is_read_only: read_only,
                        });
                StepResult {
                    exit_code: out.exit_code,
                    stdout: out.stdout_lines,
                    stderr: out.stderr_lines,
                    index_lock,
                }
            }
            Err(e) => StepResult {
                exit_code: -1,
                stdout: Vec::new(),
                stderr: vec![format!("fatal: {e}")],
                index_lock: None,
            },
        }
    }

    async fn run_steps(&self, op: GitOp, steps: Vec<CompiledStep>) -> GitOpRunResult {
        let read_only = op.is_read_only();
        let mut outcome = GitOpOutcome::ok(op);
        for step in &steps {
            let res = self.step(step, read_only).await;
            outcome.stderr.extend(res.stderr.iter().cloned());
            outcome.stdout = res.stdout.clone();
            if !res.ok() {
                outcome.success = false;
                outcome.failure = Some(classify_failure(&res.all_lines()));
                return GitOpRunResult {
                    outcome,
                    index_lock: res.index_lock,
                };
            }
        }
        GitOpRunResult {
            outcome,
            index_lock: None,
        }
    }

    fn is_rebase_active(&self) -> bool {
        self.loc.git_dir.join("rebase-merge").is_dir()
            || self.loc.git_dir.join("rebase-apply").is_dir()
    }

    async fn run_plain(&self, op: GitOp) -> GitOpRunResult {
        if let Some(steps) = compile_simple_steps(&op) {
            let prepared = match &op {
                GitOp::Merge { options, .. } if options.leaves_changes_uncommitted() => {
                    Some(if options.squash {
                        "SQUASH_MSG"
                    } else {
                        "MERGE_MSG"
                    })
                }
                GitOp::Pull { options } if options.leaves_changes_uncommitted() => {
                    Some(if options.squash {
                        "SQUASH_MSG"
                    } else {
                        "MERGE_MSG"
                    })
                }
                _ => None,
            };
            let is_ongoing_rebase = matches!(
                &op,
                GitOp::Ongoing {
                    kind: OngoingKind::Rebase,
                    step: OngoingStep::Continue | OngoingStep::Abort | OngoingStep::Skip,
                }
            );
            let mut res = self.run_steps(op, steps).await;
            if res.outcome.success
                && let Some(file) = prepared
            {
                let comment_char = git2::Repository::open(&self.loc.git_dir)
                    .ok()
                    .and_then(|r| r.config().ok())
                    .and_then(|c| c.get_string("core.commentChar").ok())
                    .map(|v| jbgit_core::parse_comment_char(Some(&v)))
                    .unwrap_or('#');
                res.outcome.prepared_message = std::fs::read_to_string(self.loc.git_dir.join(file))
                    .ok()
                    .and_then(|raw| clean_prepared_message_with_char(&raw, comment_char));
            }
            if is_ongoing_rebase {
                let active = self.is_rebase_active();
                if res.outcome.success && active {
                    res.outcome.paused_for_edit = true;
                }
                if !active {
                    let _ = std::fs::remove_dir_all(self.loc.git_dir.join("jbgit-rebase"));
                }
            }
            if res.outcome.success
                && let GitOp::AddWorktree { path, .. } = &res.outcome.op
            {
                let src = self.loc.workdir.clone();
                let dst = if path.is_relative() {
                    src.join(path)
                } else {
                    path.clone()
                };
                let _ = tokio::task::spawn_blocking(move || {
                    apply_worktreeinclude_sync(&src, &dst);
                })
                .await;
            }
            return res;
        }
        match op.clone() {
            GitOp::CherryPickAllowEmpty => {
                let commit_step = CompiledStep::new(["commit", "--allow-empty", "--no-edit"])
                    .with_env("GIT_EDITOR", ":");
                let res = self.run_steps(op.clone(), vec![commit_step]).await;
                if res.outcome.success && self.loc.git_dir.join("sequencer").join("todo").exists() {
                    let cont = CompiledStep::new(["cherry-pick", "--continue"])
                        .with_env("GIT_EDITOR", ":");
                    return self.run_steps(op, vec![cont]).await;
                }
                res
            }
            GitOp::AcceptSide { paths, ours } => self.run_accept_side(op, paths, ours).await,
            GitOp::UnresolveConflict { paths } => self.run_unresolve_conflict(op, paths).await,
            GitOp::ApplyPatch { source, options } => {
                let loc = self.loc.clone();
                let source_clone = source.clone();
                let resolved = tokio::task::spawn_blocking(move || {
                    crate::details::resolve_patch_input(&loc, &source_clone)
                })
                .await;
                let (file, stdin) = match resolved {
                    Ok(Ok(x)) => x,
                    Ok(Err(e)) => {
                        return GitOpRunResult {
                            outcome: GitOpOutcome::failed(
                                op,
                                GitFailure::PatchDoesNotApply { detail: e },
                            ),
                            index_lock: None,
                        };
                    }
                    Err(e) => {
                        return GitOpRunResult {
                            outcome: GitOpOutcome::failed(
                                op,
                                GitFailure::PatchDoesNotApply {
                                    detail: e.to_string(),
                                },
                            ),
                            index_lock: None,
                        };
                    }
                };
                let mut step =
                    CompiledStep::new(crate::details::apply_args(&options, false, file.as_deref()));
                step.stdin = stdin;
                let mut res = self.run_steps(op, vec![step]).await;
                // `--3way` prints `U <path>` on stdout and the notes on stderr.
                if let Some(GitFailure::PatchConflicts { paths }) = &mut res.outcome.failure
                    && paths.is_empty()
                {
                    *paths = jbgit_core::parse_apply_conflicts(&res.outcome.stdout);
                }
                res
            }
            GitOp::CreatePatchFile {
                source,
                output,
                reverse,
            } => {
                self.run_create_patch_file(op, source, output, reverse)
                    .await
            }
            GitOp::PatchToClipboard { source, reverse } => {
                self.run_patch_to_clipboard(op, source, reverse).await
            }
            GitOp::RewriteHistory {
                base,
                todo,
                no_verify,
            } => {
                let dir = self.loc.git_dir.join("jbgit-rebase");
                let _ = std::fs::remove_dir_all(&dir);
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    return GitOpRunResult {
                        outcome: GitOpOutcome::failed(op, GitFailure::Other(e.to_string())),
                        index_lock: None,
                    };
                }
                let mut write_err = None;
                let text = render_todo(&todo, no_verify, |i| {
                    let path = dir.join(format!("msg-{i}.txt"));
                    let msg = todo[i].message.clone().unwrap_or_default();
                    if let Err(e) = std::fs::write(&path, msg) {
                        write_err = Some(e.to_string());
                    }
                    sh_quote(&path)
                });
                let todo_path = dir.join("git-rebase-todo");
                if let Err(e) = std::fs::write(&todo_path, text) {
                    write_err = Some(e.to_string());
                }
                if let Some(e) = write_err {
                    return GitOpRunResult {
                        outcome: GitOpOutcome::failed(op, GitFailure::Other(e)),
                        index_lock: None,
                    };
                }
                let mut args = vec![
                    "rebase".to_string(),
                    "-i".to_string(),
                    "--autostash".to_string(),
                    "--no-autosquash".to_string(),
                ];
                match base {
                    Some(b) => args.push(b.to_string()),
                    None => args.push("--root".to_string()),
                }
                let step = CompiledStep::new(args)
                    .with_env("GIT_SEQUENCE_EDITOR", &sequence_editor_script(&todo_path))
                    .with_env("GIT_EDITOR", ":");
                let res = self.step(&step, false).await;
                let mut finished = finish(op, res);
                let rebase_active = self.is_rebase_active();
                if finished.outcome.success && rebase_active {
                    finished.outcome.paused_for_edit = true;
                }
                if !rebase_active && finished.index_lock.is_none() {
                    let _ = std::fs::remove_dir_all(&dir);
                }
                finished
            }
            GitOp::AddToIgnore {
                patterns,
                exclude_file,
                target_file,
            } => {
                let path = if let Some(rel) = target_file {
                    if rel.is_absolute() {
                        rel
                    } else {
                        self.loc.workdir.join(rel)
                    }
                } else if exclude_file {
                    self.loc.common_dir.join("info").join("exclude")
                } else {
                    self.loc.workdir.join(".gitignore")
                };
                let outcome = match append_lines(&path, &patterns) {
                    Ok(()) => GitOpOutcome::ok(op),
                    Err(e) => GitOpOutcome::failed(op, GitFailure::Other(e.to_string())),
                };
                GitOpRunResult {
                    outcome,
                    index_lock: None,
                }
            }
            GitOp::DeleteFiles { paths } => {
                let workdir = self.loc.workdir.clone();
                let paths_owned = paths.clone();
                let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
                    for p in &paths_owned {
                        if let Err(e) = crate::stage::safe_remove_untracked_path(&workdir, p) {
                            return Err(format!("{p}: {e}"));
                        }
                    }
                    Ok(())
                })
                .await;
                let outcome = match res {
                    Ok(Ok(())) => GitOpOutcome::ok(op),
                    Ok(Err(msg)) => GitOpOutcome::failed(op, GitFailure::Other(msg)),
                    Err(e) => GitOpOutcome::failed(op, GitFailure::Other(e.to_string())),
                };
                GitOpRunResult {
                    outcome,
                    index_lock: None,
                }
            }
            GitOp::Sequence(ops) => self.run_sequence(ops).await,
            GitOp::UpdateProject {
                mode,
                save_changes,
                update_other_branches,
                update_submodules,
            } => {
                self.run_update_project(
                    op,
                    mode,
                    save_changes,
                    update_other_branches,
                    update_submodules,
                )
                .await
            }
            GitOp::Smart(inner) => Box::pin(self.run_smart(*inner)).await,
            _ => GitOpRunResult {
                outcome: GitOpOutcome::failed(
                    op,
                    GitFailure::Other("unsupported operation".into()),
                ),
                index_lock: None,
            },
        }
    }

    async fn run_sequence(&self, ops: Vec<GitOp>) -> GitOpRunResult {
        let mut combined_stderr = Vec::new();
        let mut last_stdout = Vec::new();
        let mut any_stash_kept = false;
        let mut prepared_message = None;
        let mut update_info = None;
        let mut paused_for_edit = false;
        for inner in &ops {
            let mut res = match inner.clone() {
                GitOp::Smart(s) => Box::pin(self.run_smart(*s)).await,
                other => Box::pin(self.run_plain(other)).await,
            };
            combined_stderr.extend(res.outcome.stderr.iter().cloned());
            last_stdout = res.outcome.stdout.clone();
            any_stash_kept |= res.outcome.stash_kept;
            if res.outcome.prepared_message.is_some() {
                prepared_message = res.outcome.prepared_message.clone();
            }
            if res.outcome.update_info.is_some() {
                update_info = res.outcome.update_info.clone();
            }
            paused_for_edit |= res.outcome.paused_for_edit;
            if !res.outcome.success {
                res.outcome.stderr = combined_stderr;
                res.outcome.stash_kept = any_stash_kept;
                return res;
            }
        }
        let mut outcome = GitOpOutcome::ok(GitOp::Sequence(ops));
        outcome.stdout = last_stdout;
        outcome.stderr = combined_stderr;
        outcome.stash_kept = any_stash_kept;
        outcome.prepared_message = prepared_message;
        outcome.update_info = update_info;
        outcome.paused_for_edit = paused_for_edit;
        GitOpRunResult {
            outcome,
            index_lock: None,
        }
    }

    /// Saves local changes (including untracked) to a new stash entry.
    /// `Ok(true)` when something was stashed.
    async fn stash_save(&self, message: &str) -> Result<bool, Box<StepResult>> {
        let save = CompiledStep::new(vec![
            "stash".to_string(),
            "push".to_string(),
            "--include-untracked".to_string(),
            "-m".to_string(),
            message.to_string(),
        ]);
        let saved = self.step(&save, false).await;
        if !saved.ok() {
            return Err(Box::new(saved));
        }
        Ok(!saved
            .all_lines()
            .iter()
            .any(|l| l.contains("No local changes to save")))
    }

    /// `stash pop --index`, falling back to a plain `pop` when the index cannot be restored.
    async fn stash_restore(&self) -> StepResult {
        let pop = self
            .step(&CompiledStep::new(["stash", "pop", "--index"]), false)
            .await;
        if pop.ok() {
            return pop;
        }
        if pop
            .all_lines()
            .iter()
            .any(|l| l.contains("--index") || l.contains("index"))
            && !pop.all_lines().iter().any(|l| l.contains("CONFLICT"))
        {
            return self.step(&CompiledStep::new(["stash", "pop"]), false).await;
        }
        pop
    }

    async fn read_branch_refs(&self) -> Result<BranchRefTable, Box<StepResult>> {
        let res = self
            .step(
                &CompiledStep::new([
                    "for-each-ref",
                    BRANCH_REFS_FORMAT,
                    "refs/heads",
                    "refs/remotes",
                ]),
                true,
            )
            .await;
        if res.ok() {
            Ok(parse_branch_refs(&res.stdout))
        } else {
            Err(Box::new(res))
        }
    }

    async fn read_config(&self, key: &str) -> Option<String> {
        let res = self
            .step(
                &CompiledStep::new(["config", "--default", "", "--get", key]),
                true,
            )
            .await;
        if !res.ok() {
            return None;
        }
        res.stdout
            .iter()
            .map(|l| l.trim())
            .find(|l| !l.is_empty())
            .map(ToString::to_string)
    }

    async fn is_ancestor(&self, ancestor: Oid, descendant: Oid) -> Option<bool> {
        let res = self
            .step(
                &CompiledStep::new(vec![
                    "merge-base".to_string(),
                    "--is-ancestor".to_string(),
                    ancestor.to_string(),
                    descendant.to_string(),
                ]),
                true,
            )
            .await;
        match res.exit_code {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        }
    }

    async fn rev_parse_head(&self) -> Option<Oid> {
        let res = self
            .step(&CompiledStep::new(["rev-parse", "--verify", "HEAD"]), true)
            .await;
        res.stdout.first().and_then(|l| l.trim().parse().ok())
    }
}

/// Returns `true` only when a failed `git stash pop` actually left unmerged conflict entries.
fn stash_restore_has_conflicts(lines: &[String]) -> bool {
    if matches!(classify_failure(lines), GitFailure::Conflicts) {
        return true;
    }
    let joined = lines.join("\n");
    joined.contains("Unmerged paths:") || joined.contains("needs merge")
}

fn finish(op: GitOp, res: StepResult) -> GitOpRunResult {
    let mut out = GitOpOutcome::ok(op);
    out.stdout = res.stdout.clone();
    out.stderr = res.stderr.clone();
    if !res.ok() {
        out.success = false;
        out.failure = Some(classify_failure(&res.all_lines()));
    }
    GitOpRunResult {
        outcome: out,
        index_lock: res.index_lock,
    }
}

fn first_line(lines: &[String]) -> String {
    lines
        .iter()
        .find(|l| !l.trim().is_empty())
        .cloned()
        .unwrap_or_default()
}

fn sh_quote(path: &Path) -> String {
    let p = path.to_string_lossy().replace('\\', "/");
    format!("'{}'", p.replace('\'', r"'\''"))
}

fn sequence_editor_script(src: &Path) -> String {
    format!(
        "jbgit_seq() {{ while IFS= read -r l || [ -n \"$l\" ]; do printf '%s\\n' \"$l\"; done < {} > \"$1\"; }}; jbgit_seq",
        sh_quote(src)
    )
}

#[cfg(test)]
mod tests;
