use std::collections::HashMap;
use std::path::Path;

use jbgit_core::{GitFailure, GitOp, GitOpOutcome, classify_failure, is_reverse_conflict_state};

use crate::cli::GitCliRunner;

use super::*;

/// Compiles the CLI steps for [`GitOp::AcceptSide`]: paths whose accepted stage
/// has a blob run `git checkout --ours/--theirs` + `git add`; paths whose
/// accepted stage is absent (Delete/Modify or Both-Deleted) run `git rm -rf`.
#[cfg(test)]
pub(crate) fn compile_accept_side_steps(
    to_checkout_add: &[String],
    to_remove: &[String],
    git_ours: bool,
) -> Vec<CompiledStep> {
    compile_accept_side_steps_with_gitlinks(to_checkout_add, &[], to_remove, git_ours)
}

fn compile_accept_side_steps_with_gitlinks(
    to_checkout_add: &[String],
    to_update_gitlinks: &[(String, String)],
    to_remove: &[String],
    git_ours: bool,
) -> Vec<CompiledStep> {
    let mut steps = Vec::new();
    if !to_checkout_add.is_empty() {
        steps.push(CompiledStep::with_pathspecs(
            vec![
                "checkout".to_string(),
                if git_ours { "--ours" } else { "--theirs" }.to_string(),
            ],
            to_checkout_add,
        ));
        steps.push(CompiledStep::with_pathspecs(
            vec!["add".to_string()],
            to_checkout_add,
        ));
    }
    for (path, oid_hex) in to_update_gitlinks {
        // Update submodule gitlink index entry directly to the chosen commit OID
        // (avoids `git add` overwriting stage 0 with the unchanged submodule workdir HEAD).
        steps.push(CompiledStep::new(vec![
            "update-index".to_string(),
            "--cacheinfo".to_string(),
            format!("160000,{oid_hex},{path}"),
        ]));
    }
    if !to_remove.is_empty() {
        steps.push(CompiledStep::with_pathspecs(
            vec!["rm".to_string(), "-r".to_string(), "-f".to_string()],
            to_remove,
        ));
    }
    steps
}

pub(super) struct AcceptSidePlan {
    git_ours: bool,
    to_checkout_add: Vec<String>,
    to_update_gitlinks: Vec<(String, String)>,
    to_remove: Vec<String>,
}

/// Resolves semantic `ours` (`true` = Accept Yours, `false` = Accept Theirs)
/// against the repository state (flipping `--ours`/`--theirs` during rebase)
/// and partitions `paths` into `(to_checkout_add, to_update_gitlinks, to_remove)`
/// based on index conflict stage presence and mode.
fn plan_accept_side(git_dir: &Path, paths: &[String], ours: bool) -> AcceptSidePlan {
    let Ok(repo) = git2::Repository::open(git_dir) else {
        return AcceptSidePlan {
            git_ours: ours,
            to_checkout_add: paths.to_vec(),
            to_update_gitlinks: Vec::new(),
            to_remove: Vec::new(),
        };
    };
    let probe = crate::probe::probe_repo_state(&repo);
    let reversed = is_reverse_conflict_state(&probe.state);
    let git_ours = ours ^ reversed;

    type ConflictStageEntry = (Option<(u32, String)>, Option<(u32, String)>);
    let mut stage_entries: HashMap<String, ConflictStageEntry> = HashMap::new();
    if let Ok(index) = repo.index()
        && let Ok(conflicts) = index.conflicts()
    {
        for item in conflicts.flatten() {
            let entry_path = item
                .our
                .as_ref()
                .or(item.their.as_ref())
                .or(item.ancestor.as_ref())
                .map(|e| String::from_utf8_lossy(&e.path).replace('\\', "/"));
            if let Some(p) = entry_path {
                let our_info = item.our.as_ref().map(|e| (e.mode, e.id.to_string()));
                let their_info = item.their.as_ref().map(|e| (e.mode, e.id.to_string()));
                stage_entries.insert(p, (our_info, their_info));
            }
        }
    }

    let mut to_checkout_add = Vec::new();
    let mut to_update_gitlinks = Vec::new();
    let mut to_remove = Vec::new();
    for p in paths {
        let norm = p.replace('\\', "/");
        match stage_entries.get(&norm) {
            Some((our_info, their_info)) => {
                let chosen = if git_ours { our_info } else { their_info };
                match chosen {
                    Some((mode, oid_hex)) if *mode == jbgit_core::GIT_MODE_GITLINK => {
                        to_update_gitlinks.push((norm, oid_hex.clone()));
                    }
                    Some(_) => to_checkout_add.push(p.clone()),
                    None => to_remove.push(p.clone()),
                }
            }
            None => to_checkout_add.push(p.clone()),
        }
    }
    AcceptSidePlan {
        git_ours,
        to_checkout_add,
        to_update_gitlinks,
        to_remove,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ConflictTreeEntry {
    mode: u32,
    oid_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UnresolveIndexRecord {
    path: String,
    base: Option<ConflictTreeEntry>,
    ours: Option<ConflictTreeEntry>,
    theirs: Option<ConflictTreeEntry>,
}

#[derive(Debug, Default)]
pub(super) struct UnresolveConflictPlan {
    /// Standard `UU` paths currently resolved at stage 0 (or non-ongoing fallback)
    /// that can run `git checkout -m -- <paths>` directly.
    direct_checkout_m: Vec<String>,
    /// Per-path fallback records `(raw_path, record)` for `direct_checkout_m` entries
    /// backed by an active conflict state, used when `git checkout -m` fails or exits 0
    /// without restoring conflict stages because `REUC` is absent (e.g. after libgit2 staging).
    direct_checkout_m_fallback: Vec<(String, UnresolveIndexRecord)>,
    /// Index stage records to rewrite via `git update-index -z --index-info`.
    index_records: Vec<UnresolveIndexRecord>,
    /// Paths whose stages (`1`/`2`/`3` or `2`/`3`) were written via `update-index`
    /// and now need `git checkout -m -- <paths>` to recreate conflict markers.
    post_update_checkout_m: Vec<String>,
    /// Paths (`UD`) whose surviving stage-2 blob should be checked out to worktree.
    checkout_stage2: Vec<String>,
    /// Paths (`DU`) whose surviving stage-3 blob should be checked out to worktree.
    checkout_stage3: Vec<String>,
    /// Paths (`DD`) that should be removed from the worktree after restoring stage 1.
    remove_worktree: Vec<String>,
}

fn read_git_oid_file(path: &Path) -> Option<git2::Oid> {
    let raw = std::fs::read_to_string(path).ok()?;
    let line = raw.lines().find(|l| !l.trim().is_empty())?.trim();
    git2::Oid::from_str(line).ok()
}

fn read_sequencer_mainline_index(git_dir: &Path) -> usize {
    let Ok(raw) = std::fs::read_to_string(git_dir.join("sequencer").join("opts")) else {
        return 0;
    };
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("mainline")
            && let Some(val) = rest.trim_start().strip_prefix('=')
            && let Ok(n) = val.trim().parse::<usize>()
            && n >= 1
        {
            return n - 1;
        }
    }
    0
}

fn commit_tree(repo: &git2::Repository, oid: git2::Oid) -> Option<git2::Tree<'_>> {
    repo.find_commit(oid).ok()?.tree().ok()
}

fn parent_tree(
    repo: &git2::Repository,
    oid: git2::Oid,
    parent_idx: usize,
) -> Option<git2::Tree<'_>> {
    let commit = repo.find_commit(oid).ok()?;
    commit
        .parent(parent_idx)
        .or_else(|_| commit.parent(0))
        .ok()?
        .tree()
        .ok()
}

type OngoingConflictTrees<'repo> = (
    Option<git2::Tree<'repo>>,
    Option<git2::Tree<'repo>>,
    Option<git2::Tree<'repo>>,
);

/// Resolves `(base_tree, stage2_ours_tree, stage3_theirs_tree)` for the currently
/// active conflict-producing Git operation (Merge, Cherry-Pick, Revert, or Rebase).
fn resolve_ongoing_conflict_trees(repo: &git2::Repository) -> Option<OngoingConflictTrees<'_>> {
    let git_dir = repo.path();
    let head_oid = repo.head().ok().and_then(|h| h.target())?;

    if let Some(merge_head) = read_git_oid_file(&git_dir.join("MERGE_HEAD")) {
        let ours_tree = commit_tree(repo, head_oid);
        let theirs_tree = commit_tree(repo, merge_head);
        let base_tree = repo
            .merge_base(head_oid, merge_head)
            .ok()
            .and_then(|b| commit_tree(repo, b));
        return Some((base_tree, ours_tree, theirs_tree));
    }

    // Check CHERRY_PICK_HEAD / REVERT_HEAD before rebase-merge/stopped-sha so an
    // inner cherry-pick or revert started while paused in `rebase -i` resolves cleanly.
    if let Some(cp_head) = read_git_oid_file(&git_dir.join("CHERRY_PICK_HEAD")) {
        let mainline_idx = read_sequencer_mainline_index(git_dir);
        let ours_tree = commit_tree(repo, head_oid);
        let theirs_tree = commit_tree(repo, cp_head);
        let base_tree = parent_tree(repo, cp_head, mainline_idx);
        return Some((base_tree, ours_tree, theirs_tree));
    }

    if let Some(rev_head) = read_git_oid_file(&git_dir.join("REVERT_HEAD")) {
        let mainline_idx = read_sequencer_mainline_index(git_dir);
        let ours_tree = commit_tree(repo, head_oid);
        let base_tree = commit_tree(repo, rev_head);
        let theirs_tree = parent_tree(repo, rev_head, mainline_idx);
        return Some((base_tree, ours_tree, theirs_tree));
    }

    if let Some(rebase_commit) =
        read_git_oid_file(&git_dir.join("rebase-merge").join("stopped-sha"))
            .or_else(|| read_git_oid_file(&git_dir.join("rebase-apply").join("original-commit")))
            .or_else(|| read_git_oid_file(&git_dir.join("REBASE_HEAD")))
    {
        let ours_tree = commit_tree(repo, head_oid);
        let theirs_tree = commit_tree(repo, rebase_commit);
        let base_tree = parent_tree(repo, rebase_commit, 0);
        return Some((base_tree, ours_tree, theirs_tree));
    }

    None
}

fn lookup_tree_entry(tree: Option<&git2::Tree<'_>>, norm_path: &str) -> Option<ConflictTreeEntry> {
    let entry = tree?.get_path(Path::new(norm_path)).ok()?;
    match entry.kind() {
        Some(git2::ObjectType::Blob | git2::ObjectType::Commit) => Some(ConflictTreeEntry {
            mode: entry.filemode() as u32,
            oid_hex: entry.id().to_string(),
        }),
        _ => None,
    }
}

fn path_has_conflict_stage(idx: &git2::Index, norm_path: &str) -> bool {
    let p = Path::new(norm_path);
    idx.get_path(p, 1).is_some() || idx.get_path(p, 2).is_some() || idx.get_path(p, 3).is_some()
}

/// Inspects the active Git operation's `(base, ours, theirs)` trees and the current
/// index to plan conflict restoration across `UU`, `AA`, `UD`, `DU`, `DD`.
fn plan_unresolve_conflict(git_dir: &Path, paths: &[String]) -> UnresolveConflictPlan {
    let Ok(repo) = git2::Repository::open(git_dir) else {
        return UnresolveConflictPlan {
            direct_checkout_m: paths.to_vec(),
            ..Default::default()
        };
    };
    let Some((base_tree, ours_tree, theirs_tree)) = resolve_ongoing_conflict_trees(&repo) else {
        return UnresolveConflictPlan {
            direct_checkout_m: paths.to_vec(),
            ..Default::default()
        };
    };

    let index = repo.index().ok();
    let mut plan = UnresolveConflictPlan::default();
    for p in paths {
        let norm = p.replace('\\', "/");
        let base = lookup_tree_entry(base_tree.as_ref(), &norm);
        let ours = lookup_tree_entry(ours_tree.as_ref(), &norm);
        let theirs = lookup_tree_entry(theirs_tree.as_ref(), &norm);

        let has_gitlink = [&base, &ours, &theirs].iter().any(|e| {
            e.as_ref()
                .is_some_and(|i| i.mode == jbgit_core::GIT_MODE_GITLINK)
        });
        let has_stage0 = index
            .as_ref()
            .is_some_and(|idx| idx.get_path(Path::new(&norm), 0).is_some());

        enum ActionKind {
            DirectOnly,
            DirectWithFallback,
            PostCheckoutM,
            CheckoutStage2,
            CheckoutStage3,
            RemoveWorktree,
        }

        // Only synthesize multi-stage entries when the sides genuinely diverged;
        // clean merges/deletes/one-sided additions defer to `git checkout -m`.
        let kind = match (&base, &ours, &theirs) {
            (Some(b), Some(o), Some(t)) if o != t && b != o && b != t => {
                if !has_gitlink && has_stage0 {
                    ActionKind::DirectWithFallback
                } else {
                    ActionKind::PostCheckoutM
                }
            }
            (None, Some(o), Some(t)) if o != t => ActionKind::PostCheckoutM,
            (Some(b), Some(o), None) if b != o => ActionKind::CheckoutStage2,
            (Some(b), None, Some(t)) if b != t => ActionKind::CheckoutStage3,
            (Some(_), None, None) => ActionKind::RemoveWorktree,
            _ => ActionKind::DirectOnly,
        };

        let make_record = || UnresolveIndexRecord {
            path: norm.clone(),
            base: base.clone(),
            ours: ours.clone(),
            theirs: theirs.clone(),
        };

        match kind {
            ActionKind::DirectOnly => plan.direct_checkout_m.push(p.clone()),
            ActionKind::DirectWithFallback => {
                plan.direct_checkout_m.push(p.clone());
                plan.direct_checkout_m_fallback
                    .push((p.clone(), make_record()));
            }
            ActionKind::PostCheckoutM => {
                plan.index_records.push(make_record());
                if !has_gitlink {
                    plan.post_update_checkout_m.push(p.clone());
                }
            }
            ActionKind::CheckoutStage2 => {
                plan.index_records.push(make_record());
                if !has_gitlink {
                    plan.checkout_stage2.push(norm);
                }
            }
            ActionKind::CheckoutStage3 => {
                plan.index_records.push(make_record());
                if !has_gitlink {
                    plan.checkout_stage3.push(norm);
                }
            }
            ActionKind::RemoveWorktree => {
                plan.index_records.push(make_record());
                if !has_gitlink {
                    plan.remove_worktree.push(norm);
                }
            }
        }
    }
    plan
}

pub(super) fn compile_checkout_m_step(paths: &[String]) -> CompiledStep {
    CompiledStep::with_pathspecs(
        vec![
            "--literal-pathspecs".to_string(),
            "checkout".to_string(),
            "-m".to_string(),
        ],
        paths,
    )
}

fn compile_checkout_stage_step(stage: u8, paths: &[String]) -> CompiledStep {
    let mut payload = Vec::new();
    for p in paths {
        payload.extend_from_slice(p.as_bytes());
        payload.push(0);
    }
    CompiledStep::new([
        "checkout-index",
        "-f",
        &format!("--stage={stage}"),
        "-z",
        "--stdin",
    ])
    .with_stdin(payload)
}

fn compile_unresolve_index_steps(plan: &UnresolveConflictPlan) -> Vec<CompiledStep> {
    let mut steps = Vec::new();
    if !plan.index_records.is_empty() {
        let mut payload = Vec::new();
        for rec in &plan.index_records {
            let oid_len = rec
                .base
                .as_ref()
                .or(rec.ours.as_ref())
                .or(rec.theirs.as_ref())
                .map_or(40, |e| e.oid_hex.len());
            let zero_oid = "0".repeat(oid_len);
            payload.extend_from_slice(format!("0 {zero_oid}\t{}\0", rec.path).as_bytes());
            for (stage, entry) in [(1u8, &rec.base), (2u8, &rec.ours), (3u8, &rec.theirs)] {
                if let Some(e) = entry {
                    payload.extend_from_slice(
                        format!("{:06o} {} {stage}\t{}\0", e.mode, e.oid_hex, rec.path).as_bytes(),
                    );
                }
            }
        }
        steps.push(CompiledStep::new(["update-index", "-z", "--index-info"]).with_stdin(payload));
    }
    if !plan.post_update_checkout_m.is_empty() {
        steps.push(compile_checkout_m_step(&plan.post_update_checkout_m));
    }
    if !plan.checkout_stage2.is_empty() {
        steps.push(compile_checkout_stage_step(2, &plan.checkout_stage2));
    }
    if !plan.checkout_stage3.is_empty() {
        steps.push(compile_checkout_stage_step(3, &plan.checkout_stage3));
    }
    steps
}

impl<R: GitCliRunner> Runner<'_, R> {
    pub(super) async fn run_accept_side(
        &self,
        op: GitOp,
        paths: Vec<String>,
        ours: bool,
    ) -> GitOpRunResult {
        if paths.is_empty() {
            return GitOpRunResult {
                outcome: GitOpOutcome::ok(op),
                index_lock: None,
            };
        }
        let plan = plan_accept_side(&self.loc.git_dir, &paths, ours);
        let steps = compile_accept_side_steps_with_gitlinks(
            &plan.to_checkout_add,
            &plan.to_update_gitlinks,
            &plan.to_remove,
            plan.git_ours,
        );
        self.run_steps(op, steps).await
    }

    pub(super) async fn run_unresolve_conflict(
        &self,
        op: GitOp,
        paths: Vec<String>,
    ) -> GitOpRunResult {
        if paths.is_empty() {
            return GitOpRunResult {
                outcome: GitOpOutcome::ok(op),
                index_lock: None,
            };
        }
        let git_dir_for_plan = self.loc.git_dir.clone();
        let paths_for_plan = paths.clone();
        let mut plan = tokio::task::spawn_blocking(move || {
            plan_unresolve_conflict(&git_dir_for_plan, &paths_for_plan)
        })
        .await
        .unwrap_or_else(|_| UnresolveConflictPlan {
            direct_checkout_m: paths,
            ..Default::default()
        });
        let mut outcome = GitOpOutcome::ok(op.clone());

        if !plan.direct_checkout_m.is_empty() {
            let step = compile_checkout_m_step(&plan.direct_checkout_m);
            let res = self.step(&step, false).await;
            let fallback_entries = std::mem::take(&mut plan.direct_checkout_m_fallback);
            if res.ok() {
                outcome.stderr.extend(res.stderr);
                outcome.stdout = res.stdout;
                // When a `UU` file was resolved via libgit2 (no `REUC` index extension),
                // `git checkout -m` silently exits 0 without recreating stages 1/2/3.
                // Verify the reloaded index and fall back per-path for any still-resolved path.
                if !fallback_entries.is_empty() {
                    let git_dir_check = self.loc.git_dir.clone();
                    let still_resolved = tokio::task::spawn_blocking(move || {
                        let Ok(repo) = git2::Repository::open(&git_dir_check) else {
                            return Vec::new();
                        };
                        let Ok(idx) = repo.index() else {
                            return Vec::new();
                        };
                        fallback_entries
                            .into_iter()
                            .filter(|(_, rec)| !path_has_conflict_stage(&idx, &rec.path))
                            .collect::<Vec<_>>()
                    })
                    .await
                    .unwrap_or_default();
                    for (raw_path, rec) in still_resolved {
                        plan.post_update_checkout_m.push(raw_path);
                        plan.index_records.push(rec);
                    }
                }
            } else if res.index_lock.is_none()
                && !fallback_entries.is_empty()
                && fallback_entries.len() == plan.direct_checkout_m.len()
            {
                // `git checkout -m` failed on all fallback-backed paths (e.g. `REUC` absent);
                // rebuild stages 1/2/3 via `update-index` + `checkout -m`.
                for (raw_path, rec) in fallback_entries {
                    plan.post_update_checkout_m.push(raw_path);
                    plan.index_records.push(rec);
                }
            } else {
                outcome.stderr.extend(res.stderr.iter().cloned());
                outcome.stdout = res.stdout.clone();
                outcome.success = false;
                outcome.failure = Some(classify_failure(&res.all_lines()));
                return GitOpRunResult {
                    outcome,
                    index_lock: res.index_lock,
                };
            }
        }

        let steps = compile_unresolve_index_steps(&plan);
        for step in &steps {
            let res = self.step(step, false).await;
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

        if !plan.remove_worktree.is_empty() {
            let workdir = self.loc.workdir.clone();
            let to_remove = plan.remove_worktree;
            let removed = tokio::task::spawn_blocking(move || -> Result<(), String> {
                for p in &to_remove {
                    if let Err(e) = crate::stage::safe_remove_untracked_path(&workdir, p) {
                        return Err(format!("{p}: {e}"));
                    }
                }
                Ok(())
            })
            .await;
            match removed {
                Ok(Ok(())) => {}
                Ok(Err(msg)) => {
                    outcome.success = false;
                    outcome.failure = Some(GitFailure::Other(msg));
                }
                Err(e) => {
                    outcome.success = false;
                    outcome.failure = Some(GitFailure::Other(e.to_string()));
                }
            }
        }

        GitOpRunResult {
            outcome,
            index_lock: None,
        }
    }
}
