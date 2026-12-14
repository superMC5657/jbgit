use std::collections::HashSet;

use jbgit_core::{
    GitFailure, GitOp, GitOpOutcome, Oid, SkippedBranch, UpdateInfo, UpdateMode, UpdatedRange,
    classify_failure,
};

use crate::cli::{GitCliRunner, IndexLockConflict};

use super::*;

impl<R: GitCliRunner> Runner<'_, R> {
    /// Commits / files brought in by `ranges` (union over all ranges).
    async fn collect_update_info(
        &self,
        ranges: Vec<UpdatedRange>,
        skipped: Vec<SkippedBranch>,
    ) -> UpdateInfo {
        let mut commits: Vec<Oid> = Vec::new();
        let mut seen: HashSet<Oid> = HashSet::new();
        let mut files: HashSet<String> = HashSet::new();
        for r in &ranges {
            let list = self
                .step(
                    &CompiledStep::new(vec![
                        "rev-list".to_string(),
                        format!("--max-count={UPDATE_INFO_COMMIT_CAP}"),
                        r.after.to_string(),
                        format!("^{}", r.before),
                    ]),
                    true,
                )
                .await;
            for oid in list
                .stdout
                .iter()
                .filter_map(|l| l.trim().parse::<Oid>().ok())
            {
                if seen.insert(oid) {
                    commits.push(oid);
                }
            }
            let diff = self
                .step(
                    &CompiledStep::new(vec![
                        "diff".to_string(),
                        "--name-only".to_string(),
                        "--no-renames".to_string(),
                        r.before.to_string(),
                        r.after.to_string(),
                    ]),
                    true,
                )
                .await;
            files.extend(
                diff.stdout
                    .iter()
                    .map(|l| l.trim())
                    .filter(|l| !l.is_empty())
                    .map(ToString::to_string),
            );
        }
        UpdateInfo {
            new_commits: commits.len(),
            files_changed: files.len(),
            commits,
            ranges,
            skipped,
        }
    }

    /// `GitUpdateProcess`: save → fetch → merge/rebase current → fast-forward
    /// other tracked branches → optional submodule update → restore → [`UpdateInfo`].
    pub(super) async fn run_update_project(
        &self,
        op: GitOp,
        mode: Option<UpdateMode>,
        save_changes: bool,
        update_other_branches: bool,
        update_submodules: bool,
    ) -> GitOpRunResult {
        let fail = |op: GitOp, res: Option<StepResult>, failure: GitFailure| {
            let mut out = GitOpOutcome::failed(op, failure);
            let mut index_lock = None;
            if let Some(r) = res {
                out.stderr = r.stderr;
                index_lock = r.index_lock;
            }
            GitOpRunResult {
                outcome: out,
                index_lock,
            }
        };
        // 1. Record the pre-update positions.
        let before = match self.read_branch_refs().await {
            Ok(t) => t,
            Err(res) => {
                let msg = first_line(&res.all_lines());
                return fail(op, Some(*res), GitFailure::Other(msg));
            }
        };
        let Some(current) = before.current().cloned() else {
            return fail(
                op,
                None,
                GitFailure::Other(
                    "Update Project needs a checked-out branch (HEAD is detached)".into(),
                ),
            );
        };
        if current.upstream.is_empty() {
            return fail(
                op,
                None,
                GitFailure::Other(format!(
                    "Branch '{}' has no upstream branch to update from",
                    current.name
                )),
            );
        }
        let mode = match mode {
            Some(m) => m,
            None => {
                let branch_rebase = self
                    .read_config(&format!("branch.{}.rebase", current.name))
                    .await;
                let value = match branch_rebase {
                    Some(v) => Some(v),
                    None => self.read_config("pull.rebase").await,
                };
                UpdateMode::from_pull_rebase(value.as_deref())
            }
        };

        // 2. Save local changes.
        let stashed = if save_changes {
            match self.stash_save("jbgit update project").await {
                Ok(s) => s,
                Err(res) => {
                    let msg = format!(
                        "Could not save local changes: {}",
                        first_line(&res.all_lines())
                    );
                    return fail(op, Some(*res), GitFailure::Other(msg));
                }
            }
        } else {
            false
        };
        let mut stderr: Vec<String> = Vec::new();

        // Restores the stash after an early failure and reports `failure`.
        macro_rules! bail {
            ($res:expr, $failure:expr) => {{
                let res: StepResult = $res;
                let mut out = GitOpOutcome::failed(op.clone(), $failure);
                stderr.extend(res.stderr.iter().cloned());
                if stashed {
                    let pop = self.stash_restore().await;
                    stderr.extend(pop.stderr.iter().cloned());
                    out.stash_kept = !pop.ok();
                }
                out.stderr = stderr;
                return GitOpRunResult {
                    outcome: out,
                    index_lock: res.index_lock,
                };
            }};
        }

        // 3. Fetch.
        let fetch = self
            .step(&CompiledStep::new(["fetch", "--all", "--prune"]), false)
            .await;
        if !fetch.ok() {
            let failure = classify_failure(&fetch.all_lines());
            bail!(fetch, failure);
        }
        stderr.extend(fetch.stderr.iter().cloned());
        let fetched = match self.read_branch_refs().await {
            Ok(t) => t,
            Err(res) => {
                let msg = first_line(&res.all_lines());
                bail!(*res, GitFailure::Other(msg));
            }
        };

        // 4. Current branch.
        if fetched.tip(&current.upstream).is_none() {
            bail!(
                StepResult {
                    exit_code: 1,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                    index_lock: None,
                },
                GitFailure::UpstreamGone {
                    branch: current.name.clone(),
                    upstream: current.upstream_short.clone(),
                }
            );
        }
        let upstream_arg = if current.upstream_short.is_empty() {
            "@{u}".to_string()
        } else {
            current.upstream_short.clone()
        };
        let integrate = match mode {
            UpdateMode::Merge => CompiledStep::new(vec![
                "merge".to_string(),
                "--no-edit".to_string(),
                "--".to_string(),
                upstream_arg,
            ]),
            UpdateMode::Rebase => {
                CompiledStep::new(vec!["rebase".to_string(), "--".to_string(), upstream_arg])
            }
        }
        .with_env("GIT_EDITOR", ":");
        let res = self.step(&integrate, false).await;
        stderr.extend(res.stderr.iter().cloned());
        if !res.ok() {
            let failure = classify_failure(&res.all_lines());
            if matches!(failure, GitFailure::Conflicts) {
                let mut out = GitOpOutcome::failed(op, failure);
                out.stderr = stderr;
                out.stash_kept = stashed;
                return GitOpRunResult {
                    outcome: out,
                    index_lock: res.index_lock,
                };
            }
            let res = StepResult {
                stderr: Vec::new(),
                ..res
            };
            bail!(res, failure);
        }

        // 5. Other tracked branches: fast-forward only.
        let mut ranges: Vec<UpdatedRange> = Vec::new();
        let mut skipped: Vec<SkippedBranch> = Vec::new();
        if update_other_branches {
            for head in before
                .heads
                .iter()
                .filter(|h| !h.is_head && !h.upstream.is_empty())
            {
                let Some(up) = fetched.tip(&head.upstream) else {
                    skipped.push(SkippedBranch {
                        branch: head.name.clone(),
                        reason: format!("upstream '{}' is gone", head.upstream_short),
                    });
                    continue;
                };
                if up == head.oid || self.is_ancestor(up, head.oid).await == Some(true) {
                    continue;
                }
                if self.is_ancestor(head.oid, up).await != Some(true) {
                    skipped.push(SkippedBranch {
                        branch: head.name.clone(),
                        reason: format!("diverged from '{}'", head.upstream_short),
                    });
                    continue;
                }
                let ff = self
                    .step(
                        &CompiledStep::new(vec![
                            "fetch".to_string(),
                            ".".to_string(),
                            format!("{}:refs/heads/{}", head.upstream, head.name),
                        ]),
                        false,
                    )
                    .await;
                if ff.ok() {
                    ranges.push(UpdatedRange {
                        branch: head.name.clone(),
                        before: head.oid,
                        after: up,
                    });
                } else {
                    skipped.push(SkippedBranch {
                        branch: head.name.clone(),
                        reason: first_line(&ff.all_lines()),
                    });
                }
            }
        }
        if let Some(after) = self.rev_parse_head().await
            && after != current.oid
        {
            ranges.insert(
                0,
                UpdatedRange {
                    branch: current.name.clone(),
                    before: current.oid,
                    after,
                },
            );
        }
        let info = self.collect_update_info(ranges, skipped).await;

        // 5b. Update initialized submodules when requested.
        let mut submodule_err: Option<(GitFailure, Option<IndexLockConflict>)> = None;
        if update_submodules {
            let sub = self
                .step(
                    &CompiledStep::new(["submodule", "update", "--recursive"]),
                    false,
                )
                .await;
            stderr.extend(sub.stderr.iter().cloned());
            if !sub.ok() {
                submodule_err = Some((classify_failure(&sub.all_lines()), sub.index_lock));
            }
        }

        // 6. Restore local changes.
        let mut outcome = GitOpOutcome::ok(op);
        outcome.update_info = Some(info);
        outcome.stderr = stderr;
        let mut res = GitOpRunResult {
            outcome,
            index_lock: None,
        };
        if let Some((failure, lock)) = submodule_err {
            res.outcome.success = false;
            res.outcome.failure = Some(failure);
            res.outcome.stash_kept = stashed;
            res.index_lock = lock;
        } else if stashed {
            self.restore_stash_into(&mut res).await;
        }
        res
    }

    /// `GitPreservingProcess`: stash local changes (including untracked),
    /// run the operation, then pop them back.
    pub(super) async fn run_smart(&self, inner: GitOp) -> GitOpRunResult {
        let label = inner.label();
        let stashed = match self.stash_save(&format!("jbgit smart: {label}")).await {
            Ok(s) => s,
            Err(saved) => {
                let mut out = GitOpOutcome::failed(
                    GitOp::Smart(Box::new(inner)),
                    GitFailure::Other(format!(
                        "Could not save local changes: {}",
                        first_line(&saved.all_lines())
                    )),
                );
                out.stderr = saved.stderr;
                return GitOpRunResult {
                    outcome: out,
                    index_lock: saved.index_lock,
                };
            }
        };

        let mut res = Box::pin(self.run_plain(inner.clone())).await;
        res.outcome.op = GitOp::Smart(Box::new(inner));
        if !stashed {
            return res;
        }
        if matches!(res.outcome.failure, Some(GitFailure::Conflicts)) || res.outcome.paused_for_edit
        {
            res.outcome.stash_kept = true;
            return res;
        }
        self.restore_stash_into(&mut res).await;
        res
    }

    /// Restores the auto-stashed working tree after a preserving operation (`run_smart` /
    /// `run_update_project`), marking `stash_kept` on failure and only classifying the
    /// outcome as `GitFailure::Conflicts` when `git stash pop` emitted real conflict signals.
    async fn restore_stash_into(&self, res: &mut GitOpRunResult) {
        let pop = self.stash_restore().await;
        res.outcome.stderr.extend(pop.stderr.iter().cloned());
        if !pop.ok() {
            res.outcome.stash_kept = true;
            if res.outcome.success && stash_restore_has_conflicts(&pop.all_lines()) {
                res.outcome.success = false;
                res.outcome.failure = Some(GitFailure::Conflicts);
            }
            if res.index_lock.is_none() {
                res.index_lock = pop.index_lock;
            }
        }
    }
}
