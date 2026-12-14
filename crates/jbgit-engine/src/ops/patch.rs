use std::collections::HashSet;
use std::path::PathBuf;

use jbgit_core::{GitFailure, GitOp, GitOpOutcome, PatchSource, classify_failure};

use crate::cli::{GitCliRunner, IndexLockConflict};

use super::*;

/// Standard Git empty-tree object id (used when diffing against an unborn HEAD).
const EMPTY_TREE_OID: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

pub(crate) fn compile_patch_source(
    source: &PatchSource,
    reverse: bool,
    head_exists: bool,
) -> Vec<CompiledStep> {
    match source {
        PatchSource::Commits { oids, .. } => {
            if !reverse {
                oids.iter()
                    .rev()
                    .map(|oid| {
                        CompiledStep::new(["format-patch", "--stdout", "-1", &oid.to_string()])
                    })
                    .collect()
            } else {
                oids.iter()
                    .map(|oid| {
                        CompiledStep::new(["show", "--format=", "--patch", "-R", &oid.to_string()])
                    })
                    .collect()
            }
        }
        PatchSource::CommitFile { oid, path } => {
            let mut args = vec![
                "show".to_string(),
                "--format=".to_string(),
                "--patch".to_string(),
            ];
            if reverse {
                args.push("-R".to_string());
            }
            args.push(oid.to_string());
            args.push("--".to_string());
            args.push(path.clone());
            vec![CompiledStep::new(args)]
        }
        PatchSource::StagePaths {
            staged, unstaged, ..
        } => {
            let staged_set: HashSet<&str> = staged.iter().map(String::as_str).collect();
            let unstaged_set: HashSet<&str> = unstaged.iter().map(String::as_str).collect();
            let mut both: Vec<String> = staged_set
                .intersection(&unstaged_set)
                .map(|s| (*s).to_string())
                .collect();
            let mut staged_only: Vec<String> = staged_set
                .difference(&unstaged_set)
                .map(|s| (*s).to_string())
                .collect();
            let mut unstaged_only: Vec<String> = unstaged_set
                .difference(&staged_set)
                .map(|s| (*s).to_string())
                .collect();
            both.sort();
            staged_only.sort();
            unstaged_only.sort();

            let mut steps = Vec::new();
            if !both.is_empty() {
                let mut args = vec!["diff".to_string()];
                if reverse {
                    args.push("-R".to_string());
                }
                args.push(if head_exists { "HEAD" } else { EMPTY_TREE_OID }.to_string());
                args.push("--".to_string());
                args.extend(both);
                steps.push(CompiledStep::new(args));
            }
            if !staged_only.is_empty() {
                let mut args = vec!["diff".to_string(), "--cached".to_string()];
                if reverse {
                    args.push("-R".to_string());
                }
                args.push("--".to_string());
                args.extend(staged_only);
                steps.push(CompiledStep::new(args));
            }
            if !unstaged_only.is_empty() {
                let mut args = vec!["diff".to_string()];
                if reverse {
                    args.push("-R".to_string());
                }
                args.push("--".to_string());
                args.extend(unstaged_only);
                steps.push(CompiledStep::new(args));
            }
            steps
        }
    }
}

impl<R: GitCliRunner> Runner<'_, R> {
    async fn collect_patch_lines(
        &self,
        source: &PatchSource,
        reverse: bool,
    ) -> Result<Vec<String>, Box<(GitFailure, Vec<String>, Option<IndexLockConflict>)>> {
        let head_exists = git2::Repository::open(&self.loc.git_dir)
            .ok()
            .is_some_and(|r| r.head().is_ok());
        let steps = compile_patch_source(source, reverse, head_exists);
        let mut lines: Vec<String> = Vec::new();
        for step in &steps {
            let res = self.step(step, true).await;
            if !res.ok() {
                let failure = classify_failure(&res.all_lines());
                return Err(Box::new((failure, res.stderr, res.index_lock)));
            }
            lines.extend(res.stdout);
        }

        if let PatchSource::StagePaths {
            staged,
            unstaged,
            untracked,
        } = source
        {
            let tracked: HashSet<&str> = staged
                .iter()
                .chain(unstaged.iter())
                .map(String::as_str)
                .collect();
            let mut extra: Vec<&str> = untracked
                .iter()
                .map(String::as_str)
                .filter(|p| !tracked.contains(*p))
                .collect();
            extra.sort_unstable();
            extra.dedup();
            for rel in extra {
                let abs = self.loc.workdir.join(rel);
                let meta = match std::fs::symlink_metadata(&abs) {
                    Ok(m) => m,
                    Err(e) => {
                        return Err(Box::new((
                            GitFailure::Other(format!("failed to read '{rel}': {e}")),
                            Vec::new(),
                            None,
                        )));
                    }
                };
                if meta.file_type().is_symlink() {
                    let target = match std::fs::read_link(&abs) {
                        Ok(t) => t.to_string_lossy().replace('\\', "/"),
                        Err(e) => {
                            return Err(Box::new((
                                GitFailure::Other(format!("failed to read symlink '{rel}': {e}")),
                                Vec::new(),
                                None,
                            )));
                        }
                    };
                    let norm = rel.replace('\\', "/");
                    lines.push(format!("diff --git a/{norm} b/{norm}"));
                    if reverse {
                        lines.push("deleted file mode 120000".to_string());
                        lines.push(format!("--- a/{norm}"));
                        lines.push("+++ /dev/null".to_string());
                        lines.push("@@ -1 +0,0 @@".to_string());
                        lines.push(format!("-{target}"));
                        lines.push("\\ No newline at end of file".to_string());
                    } else {
                        lines.push("new file mode 120000".to_string());
                        lines.push("--- /dev/null".to_string());
                        lines.push(format!("+++ b/{norm}"));
                        lines.push("@@ -0,0 +1 @@".to_string());
                        lines.push(format!("+{target}"));
                        lines.push("\\ No newline at end of file".to_string());
                    }
                    continue;
                }
                let use_binary_cli = meta.len() as usize > jbgit_core::MAX_DIFF_FILE_BYTES;
                let maybe_patch = if use_binary_cli {
                    None
                } else {
                    let abs_read = abs.clone();
                    let bytes =
                        match tokio::task::spawn_blocking(move || std::fs::read(&abs_read)).await {
                            Ok(Ok(b)) => b,
                            Ok(Err(e)) => {
                                return Err(Box::new((
                                    GitFailure::Other(format!("failed to read '{rel}': {e}")),
                                    Vec::new(),
                                    None,
                                )));
                            }
                            Err(e) => {
                                return Err(Box::new((
                                    GitFailure::Other(format!("failed to read '{rel}': {e}")),
                                    Vec::new(),
                                    None,
                                )));
                            }
                        };
                    jbgit_core::build_untracked_file_patch(rel, &bytes, reverse)
                };
                if let Some(patch_text) = maybe_patch {
                    let trimmed = patch_text.strip_suffix('\n').unwrap_or(&patch_text);
                    if !trimmed.is_empty() {
                        lines.extend(trimmed.split('\n').map(str::to_string));
                    }
                } else {
                    // Binary untracked file: delegate to `git diff --no-index --binary`.
                    let args = if reverse {
                        vec![
                            "diff".to_string(),
                            "--no-index".to_string(),
                            "--binary".to_string(),
                            "--".to_string(),
                            rel.to_string(),
                            "/dev/null".to_string(),
                        ]
                    } else {
                        vec![
                            "diff".to_string(),
                            "--no-index".to_string(),
                            "--binary".to_string(),
                            "--".to_string(),
                            "/dev/null".to_string(),
                            rel.to_string(),
                        ]
                    };
                    let res = self.step(&CompiledStep::new(args), true).await;
                    // `git diff --no-index` exits 1 when differences exist.
                    if res.exit_code != 0 && res.exit_code != 1 {
                        let failure = classify_failure(&res.all_lines());
                        return Err(Box::new((failure, res.stderr, res.index_lock)));
                    }
                    lines.extend(res.stdout);
                }
            }
        }
        Ok(lines)
    }

    pub(super) async fn run_patch_to_clipboard(
        &self,
        op: GitOp,
        source: PatchSource,
        reverse: bool,
    ) -> GitOpRunResult {
        match self.collect_patch_lines(&source, reverse).await {
            Ok(stdout) => {
                let mut outcome = GitOpOutcome::ok(op);
                outcome.stdout = stdout;
                GitOpRunResult {
                    outcome,
                    index_lock: None,
                }
            }
            Err(err) => {
                let (failure, stderr, index_lock) = *err;
                let mut outcome = GitOpOutcome::failed(op, failure);
                outcome.stderr = stderr;
                GitOpRunResult {
                    outcome,
                    index_lock,
                }
            }
        }
    }

    pub(super) async fn run_create_patch_file(
        &self,
        op: GitOp,
        source: PatchSource,
        output: PathBuf,
        reverse: bool,
    ) -> GitOpRunResult {
        let abs = if output.is_absolute() {
            output.clone()
        } else {
            self.loc.workdir.join(&output)
        };
        let raw_s = output.to_string_lossy();
        let wants_dir = abs.is_dir() || raw_s.ends_with('/') || raw_s.ends_with('\\');

        // Directory target for non-reversed commit range -> `git format-patch -o <dir>`.
        if wants_dir
            && !reverse
            && let PatchSource::Commits { oids, .. } = &source
        {
            if oids.is_empty() {
                return GitOpRunResult {
                    outcome: GitOpOutcome::ok(op),
                    index_lock: None,
                };
            }
            if let Err(e) = std::fs::create_dir_all(&abs) {
                return GitOpRunResult {
                    outcome: GitOpOutcome::failed(op, GitFailure::Other(e.to_string())),
                    index_lock: None,
                };
            }
            let out_dir = abs.display().to_string();
            // Emit one format-patch invocation per commit (oldest first) so
            // non-contiguous selections export only the selected commits with
            // clean sequential numbering (`0001-…`, `0002-…`).
            let steps: Vec<CompiledStep> = oids
                .iter()
                .rev()
                .enumerate()
                .map(|(idx, oid)| {
                    CompiledStep::new(vec![
                        "format-patch".to_string(),
                        "-o".to_string(),
                        out_dir.clone(),
                        "--start-number".to_string(),
                        (idx + 1).to_string(),
                        "-1".to_string(),
                        oid.to_string(),
                    ])
                })
                .collect();
            return self.run_steps(op, steps).await;
        }

        let dest = if wants_dir {
            let repo_name = self
                .loc
                .workdir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "repo".into());
            abs.join(source.suggested_filename(&repo_name))
        } else {
            abs
        };

        let lines = match self.collect_patch_lines(&source, reverse).await {
            Ok(l) => l,
            Err(err) => {
                let (failure, stderr, index_lock) = *err;
                let mut outcome = GitOpOutcome::failed(op, failure);
                outcome.stderr = stderr;
                return GitOpRunResult {
                    outcome,
                    index_lock,
                };
            }
        };
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            return GitOpRunResult {
                outcome: GitOpOutcome::failed(op, GitFailure::Other(e.to_string())),
                index_lock: None,
            };
        }
        let mut content = lines.join("\n");
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        if let Err(e) = std::fs::write(&dest, content.as_bytes()) {
            return GitOpRunResult {
                outcome: GitOpOutcome::failed(op, GitFailure::Other(e.to_string())),
                index_lock: None,
            };
        }
        let mut outcome = GitOpOutcome::ok(op);
        outcome.stdout = vec![dest.display().to_string()];
        GitOpRunResult {
            outcome,
            index_lock: None,
        }
    }
}
