use std::fs;
use std::path::Path;

use git2::{Delta, DiffFindOptions, DiffOptions, Repository, SubmoduleIgnore, SubmoduleStatus};
use jbgit_core::{
    BinaryDiffInfo, DiffHunk, DiffLine, DiffLineKind, EpochToken, FileModeChange, GIT_MODE_GITLINK,
    GIT_MODE_REGULAR, LfsDiff, MAX_DIFF_LINES, StageDiffHunk, StageLineTracker, SubmoduleState,
    parse_lfs_pointer,
};

use crate::blob_reader::{
    CheckedBlob, effective_worktree_mode, path_has_lfs_filter, read_head_tree_path,
    read_index_entry, read_tree_path, read_worktree_path,
};
use crate::error::EngineError;
use crate::pool::{LARGE_INDEX_ENTRIES, copies_from_unmodified_allowed, with_thread_repo};
use crate::probe::{RepoLocation, to_core_oid};

use super::*;

fn detect_submodule_diff(repo: &Repository, path: &str) -> Option<SubmoduleDiffInfo> {
    let norm = path.replace('\\', "/");
    let subs = repo.submodules().ok()?;
    for sub in subs {
        let sub_path = sub.path().to_string_lossy().replace('\\', "/");
        if sub_path == norm {
            let status_key = sub.name().ok().unwrap_or(sub_path.as_str());
            let st = repo
                .submodule_status(status_key, SubmoduleIgnore::None)
                .unwrap_or(SubmoduleStatus::empty());
            let state = SubmoduleState {
                new_commits: st.contains(SubmoduleStatus::WD_MODIFIED),
                dirty_workdir: st.intersects(
                    SubmoduleStatus::WD_INDEX_MODIFIED
                        | SubmoduleStatus::WD_WD_MODIFIED
                        | SubmoduleStatus::WD_UNTRACKED,
                ),
                uninitialized: st.contains(SubmoduleStatus::WD_UNINITIALIZED),
            };
            return Some(SubmoduleDiffInfo {
                head_oid: sub.head_id().map(to_core_oid),
                index_oid: sub.index_id().map(to_core_oid),
                workdir_oid: sub.workdir_id().map(to_core_oid),
                state,
            });
        }
    }
    None
}

fn empty_submodule_diff(key: StageDiffKey, info: SubmoduleDiffInfo) -> ThreeDocStageDiff {
    ThreeDocStageDiff {
        key,
        vcs_exists: info.head_oid.is_some(),
        staged_exists: info.index_oid.is_some(),
        local_exists: info.workdir_oid.is_some(),
        vcs_bytes: Vec::new(),
        staged_bytes: Vec::new(),
        local_bytes: Vec::new(),
        file_mode: GIT_MODE_GITLINK,
        mode_change: None,
        is_symlink: false,
        is_binary: false,
        binary: None,
        is_conflicted: false,
        submodule: Some(info),
        lfs: None,
        tracker: StageLineTracker::new(b"", b"", b""),
        hunks: Vec::new(),
        is_truncated: false,
        is_too_large: false,
    }
}

/// Whether `path` has any (stage 0 or conflict stage) entry in the index.
fn index_has_path(repo: &Repository, path: &str) -> bool {
    let Ok(index) = repo.index() else {
        return false;
    };
    let rel = Path::new(path);
    (0..=3).any(|stage| index.get_path(rel, stage).is_some())
}

pub(super) struct ThreeDocPaths {
    head_path: String,
    staged_path: String,
    local_path: String,
}

#[cfg(test)]
thread_local! {
    /// Number of `HEAD -> index` source scans run on this thread (test probe).
    pub(super) static HEAD_TO_INDEX_SOURCE_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn find_head_to_index_source(
    repo: &Repository,
    staged_path: &str,
    token: &EpochToken,
) -> Option<String> {
    if token.is_stale() {
        return None;
    }
    #[cfg(test)]
    HEAD_TO_INDEX_SOURCE_SCANS.with(|n| n.set(n.get() + 1));
    let head_tree = repo.head().ok()?.peel_to_commit().ok()?.tree().ok()?;
    let index_entries = repo.index().map(|idx| idx.len()).unwrap_or(0);
    // Changed-only `HEAD -> index` diff first: cheap (unmodified subtrees are skipped
    // by OID) and tells how many added files a copy scan would have to pair.
    let mut diff = repo.diff_tree_to_index(Some(&head_tree), None, None).ok()?;
    if token.is_stale() {
        return None;
    }
    let added = diff.deltas().filter(|d| d.status() == Delta::Added).count();
    let mut find_opts = DiffFindOptions::new();
    find_opts.renames(true).copies(true);
    if copies_from_unmodified_allowed(index_entries, added) {
        let mut diff_opts = DiffOptions::new();
        diff_opts.include_unmodified(true);
        find_opts.copies_from_unmodified(true);
        diff = repo
            .diff_tree_to_index(Some(&head_tree), None, Some(&mut diff_opts))
            .ok()?;
        if token.is_stale() {
            return None;
        }
    }
    diff.find_similar(Some(&mut find_opts)).ok()?;
    if token.is_stale() {
        return None;
    }
    for delta in diff.deltas() {
        if !matches!(delta.status(), Delta::Renamed | Delta::Copied) {
            continue;
        }
        let new_p = delta
            .new_file()
            .path()
            .map(|p| p.to_string_lossy().replace('\\', "/"));
        if new_p.as_deref() == Some(staged_path) {
            return delta
                .old_file()
                .path()
                .map(|p| p.to_string_lossy().replace('\\', "/"));
        }
    }
    None
}

pub(super) fn find_index_to_workdir_rename_target(
    repo: &Repository,
    staged_path: &str,
    token: &EpochToken,
) -> Option<String> {
    if token.is_stale() {
        return None;
    }
    let index_entries = repo.index().map(|idx| idx.len()).unwrap_or(0);
    if index_entries > LARGE_INDEX_ENTRIES {
        return None;
    }
    let mut diff_opts = DiffOptions::new();
    diff_opts
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .show_untracked_content(true);
    let mut diff = repo
        .diff_index_to_workdir(None, Some(&mut diff_opts))
        .ok()?;
    if token.is_stale() {
        return None;
    }
    let mut find_opts = DiffFindOptions::new();
    find_opts.renames(true).for_untracked(true);
    diff.find_similar(Some(&mut find_opts)).ok()?;
    if token.is_stale() {
        return None;
    }
    for delta in diff.deltas() {
        if delta.status() != Delta::Renamed {
            continue;
        }
        let old_p = delta
            .old_file()
            .path()
            .map(|p| p.to_string_lossy().replace('\\', "/"));
        if old_p.as_deref() == Some(staged_path) {
            return delta
                .new_file()
                .path()
                .map(|p| p.to_string_lossy().replace('\\', "/"));
        }
    }
    None
}

/// Independently resolves the `HEAD`, `Staged` (index), and `Local` (workdir) paths
/// for a staging diff key, handling staged renames/copies, unstaged renames, and
/// dual-stage renames (`HEAD:a -> Index:b -> Workdir:c`).
fn resolve_three_doc_paths(
    repo: &Repository,
    workdir: &Path,
    key: &StageDiffKey,
    token: &EpochToken,
) -> ThreeDocPaths {
    match key.side {
        StageDiffSide::Staged => {
            let staged_path = key.path.clone();
            let head_path = key.old_path.clone().unwrap_or_else(|| staged_path.clone());
            let local_path = if fs::symlink_metadata(workdir.join(&staged_path)).is_ok() {
                staged_path.clone()
            } else {
                find_index_to_workdir_rename_target(repo, &staged_path, token)
                    .unwrap_or_else(|| staged_path.clone())
            };
            ThreeDocPaths {
                head_path,
                staged_path,
                local_path,
            }
        }
        StageDiffSide::Unstaged => {
            let local_path = key.path.clone();
            let staged_path = key.old_path.clone().unwrap_or_else(|| local_path.clone());
            let in_head = repo
                .head()
                .ok()
                .and_then(|h| h.peel_to_commit().ok())
                .and_then(|c| c.tree().ok())
                .is_some_and(|t| t.get_path(Path::new(&staged_path)).is_ok());
            // Only a path that is staged in the index but absent from `HEAD` (a staged
            // add/rename/copy target) can have a different `HEAD` source. Untracked
            // files are not in the index, so the repo-wide similarity scan is skipped.
            let head_path = if in_head || !index_has_path(repo, &staged_path) {
                staged_path.clone()
            } else {
                find_head_to_index_source(repo, &staged_path, token)
                    .unwrap_or_else(|| staged_path.clone())
            };
            ThreeDocPaths {
                head_path,
                staged_path,
                local_path,
            }
        }
        StageDiffSide::AmendCommit => ThreeDocPaths {
            head_path: key.old_path.clone().unwrap_or_else(|| key.path.clone()),
            staged_path: key.path.clone(),
            local_path: key.path.clone(),
        },
    }
}

pub(crate) fn load_stage_file_diff_sync(
    location: &RepoLocation,
    key: &StageDiffKey,
    token: &EpochToken,
) -> Result<ThreeDocStageDiff, EngineError> {
    if token.is_stale() {
        return Err(EngineError::Cancelled);
    }

    with_thread_repo(&location.git_dir, |repo| {
        if token.is_stale() {
            return Err(EngineError::Cancelled);
        }

        if let Some(info) = detect_submodule_diff(repo, &key.path) {
            return Ok(empty_submodule_diff(key.clone(), info));
        }

        let lfs_filter = path_has_lfs_filter(repo, &key.path);

        if key.side == StageDiffSide::AmendCommit {
            let vcs_lookup = key.old_path.as_deref().unwrap_or(&key.path);
            let (vcs_side, head_side) = match repo.head().ok().and_then(|h| h.peel_to_commit().ok())
            {
                Some(commit) => {
                    let parent_res = commit
                        .parent(0)
                        .ok()
                        .and_then(|p| p.tree().ok())
                        .map(|t| read_tree_path(repo, &t, vcs_lookup))
                        .unwrap_or(CheckedBlob::Missing);
                    let head_res = commit
                        .tree()
                        .ok()
                        .map(|t| read_tree_path(repo, &t, &key.path))
                        .unwrap_or(CheckedBlob::Missing);
                    (parent_res, head_res)
                }
                None => (CheckedBlob::Missing, CheckedBlob::Missing),
            };

            if token.is_stale() {
                return Err(EngineError::Cancelled);
            }

            let file_mode = head_side
                .mode()
                .or(vcs_side.mode())
                .unwrap_or(GIT_MODE_REGULAR);
            let mode_change = FileModeChange::from_modes(vcs_side.mode(), head_side.mode());
            let is_symlink = vcs_side.is_symlink() || head_side.is_symlink();
            if file_mode == GIT_MODE_GITLINK {
                return Ok(empty_submodule_diff(
                    key.clone(),
                    SubmoduleDiffInfo {
                        head_oid: None,
                        index_oid: None,
                        workdir_oid: None,
                        state: SubmoduleState::default(),
                    },
                ));
            }
            let vcs_exists = vcs_side.exists();
            let head_exists = head_side.exists();
            if vcs_side.is_too_large() || head_side.is_too_large() {
                return Ok(ThreeDocStageDiff {
                    key: key.clone(),
                    vcs_exists,
                    staged_exists: head_exists,
                    local_exists: head_exists,
                    vcs_bytes: Vec::new(),
                    staged_bytes: Vec::new(),
                    local_bytes: Vec::new(),
                    file_mode,
                    mode_change,
                    is_symlink,
                    is_binary: false,
                    binary: None,
                    is_conflicted: false,
                    submodule: None,
                    lfs: None,
                    tracker: StageLineTracker::new(b"", b"", b""),
                    hunks: Vec::new(),
                    is_truncated: false,
                    is_too_large: true,
                });
            }

            let (vcs_size, vcs_oid) = vcs_side.metadata();
            let (head_size, head_oid) = head_side.metadata();
            let (vcs_opt, _, vcs_bin) = vcs_side.into_parts();
            let (head_opt, _, head_bin) = head_side.into_parts();
            let is_binary = vcs_bin || head_bin;
            let vcs_bytes = vcs_opt.unwrap_or_default();
            let head_bytes = head_opt.unwrap_or_default();

            let old_ptr = parse_lfs_pointer(&vcs_bytes);
            let new_ptr = parse_lfs_pointer(&head_bytes);
            if old_ptr.is_some() || new_ptr.is_some() {
                return Ok(ThreeDocStageDiff {
                    key: key.clone(),
                    vcs_exists,
                    staged_exists: head_exists,
                    local_exists: head_exists,
                    vcs_bytes,
                    staged_bytes: head_bytes.clone(),
                    local_bytes: head_bytes,
                    file_mode,
                    mode_change,
                    is_symlink,
                    is_binary: false,
                    binary: None,
                    is_conflicted: false,
                    submodule: None,
                    lfs: Some(LfsDiff {
                        old: old_ptr,
                        new: new_ptr,
                        filter_detected: lfs_filter,
                    }),
                    tracker: StageLineTracker::new(b"", b"", b""),
                    hunks: Vec::new(),
                    is_truncated: false,
                    is_too_large: false,
                });
            }

            if is_binary {
                return Ok(ThreeDocStageDiff {
                    key: key.clone(),
                    vcs_exists,
                    staged_exists: head_exists,
                    local_exists: head_exists,
                    vcs_bytes,
                    staged_bytes: head_bytes.clone(),
                    local_bytes: head_bytes,
                    file_mode,
                    mode_change,
                    is_symlink,
                    is_binary: true,
                    binary: Some(BinaryDiffInfo {
                        old_size: vcs_size,
                        new_size: head_size,
                        old_oid: vcs_oid,
                        new_oid: head_oid,
                    }),
                    is_conflicted: false,
                    submodule: None,
                    lfs: None,
                    tracker: StageLineTracker::new(b"", b"", b""),
                    hunks: Vec::new(),
                    is_truncated: false,
                    is_too_large: false,
                });
            }

            let tracker = StageLineTracker::new_with_whitespace(
                &vcs_bytes,
                &head_bytes,
                &head_bytes,
                key.whitespace,
            );
            if token.is_stale() {
                return Err(EngineError::Cancelled);
            }
            let (hunks, is_truncated) =
                tracker.build_interactive_hunks(true, key.context, MAX_DIFF_LINES);
            if token.is_stale() {
                return Err(EngineError::Cancelled);
            }

            return Ok(ThreeDocStageDiff {
                key: key.clone(),
                vcs_exists,
                staged_exists: head_exists,
                local_exists: head_exists,
                vcs_bytes,
                staged_bytes: head_bytes.clone(),
                local_bytes: head_bytes,
                file_mode,
                mode_change,
                is_symlink,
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
        }

        let paths = resolve_three_doc_paths(repo, &location.workdir, key, token);
        if token.is_stale() {
            return Err(EngineError::Cancelled);
        }

        let vcs_side = read_head_tree_path(repo, &paths.head_path);
        let (staged_side, is_conflicted) = read_index_entry(repo, &paths.staged_path);
        let local_side = read_worktree_path(&location.workdir, &paths.local_path)?;

        if token.is_stale() {
            return Err(EngineError::Cancelled);
        }

        let file_mode = staged_side
            .mode()
            .or(vcs_side.mode())
            .or(local_side.mode())
            .unwrap_or(GIT_MODE_REGULAR);
        let mode_change = if key.side == StageDiffSide::Staged {
            FileModeChange::from_modes(vcs_side.mode(), staged_side.mode())
        } else {
            let eff_local_mode =
                effective_worktree_mode(repo, local_side.mode(), staged_side.mode());
            FileModeChange::from_modes(staged_side.mode(), eff_local_mode)
        };
        let is_symlink =
            vcs_side.is_symlink() || staged_side.is_symlink() || local_side.is_symlink();
        if file_mode == GIT_MODE_GITLINK {
            return Ok(empty_submodule_diff(
                key.clone(),
                SubmoduleDiffInfo {
                    head_oid: None,
                    index_oid: None,
                    workdir_oid: None,
                    state: SubmoduleState::default(),
                },
            ));
        }
        let vcs_exists = vcs_side.exists();
        let staged_exists = staged_side.exists();
        let local_exists = local_side.exists();

        if vcs_side.is_too_large() || staged_side.is_too_large() || local_side.is_too_large() {
            return Ok(ThreeDocStageDiff {
                key: key.clone(),
                vcs_exists,
                staged_exists,
                local_exists,
                vcs_bytes: Vec::new(),
                staged_bytes: Vec::new(),
                local_bytes: Vec::new(),
                file_mode,
                mode_change,
                is_symlink,
                is_binary: false,
                binary: None,
                is_conflicted,
                submodule: None,
                lfs: None,
                tracker: StageLineTracker::new(b"", b"", b""),
                hunks: Vec::new(),
                is_truncated: false,
                is_too_large: true,
            });
        }

        let (vcs_size, vcs_oid) = vcs_side.metadata();
        let (staged_size, staged_oid) = staged_side.metadata();
        let (local_size, local_oid) = local_side.metadata();
        let (vcs_opt, _, vcs_bin) = vcs_side.into_parts();
        let (staged_opt, _, staged_bin) = staged_side.into_parts();
        let (local_opt, _, local_bin) = local_side.into_parts();
        let is_binary = vcs_bin || staged_bin || local_bin;

        let vcs_bytes = vcs_opt.unwrap_or_default();
        let staged_bytes = staged_opt.unwrap_or_default();
        let local_bytes = local_opt.unwrap_or_default();

        let (old_ptr, new_ptr) = if key.side == StageDiffSide::Staged {
            (
                parse_lfs_pointer(&vcs_bytes),
                parse_lfs_pointer(&staged_bytes),
            )
        } else {
            (
                parse_lfs_pointer(&staged_bytes),
                parse_lfs_pointer(&local_bytes),
            )
        };
        if old_ptr.is_some() || new_ptr.is_some() {
            return Ok(ThreeDocStageDiff {
                key: key.clone(),
                vcs_exists,
                staged_exists,
                local_exists,
                vcs_bytes,
                staged_bytes,
                local_bytes,
                file_mode,
                mode_change,
                is_symlink,
                is_binary: false,
                binary: None,
                is_conflicted,
                submodule: None,
                lfs: Some(LfsDiff {
                    old: old_ptr,
                    new: new_ptr,
                    filter_detected: lfs_filter,
                }),
                tracker: StageLineTracker::new(b"", b"", b""),
                hunks: Vec::new(),
                is_truncated: false,
                is_too_large: false,
            });
        }

        if is_binary {
            let (old_size, old_oid, new_size, new_oid) = if key.side == StageDiffSide::Staged {
                (vcs_size, vcs_oid, staged_size, staged_oid)
            } else {
                (staged_size, staged_oid, local_size, local_oid)
            };
            return Ok(ThreeDocStageDiff {
                key: key.clone(),
                vcs_exists,
                staged_exists,
                local_exists,
                vcs_bytes,
                staged_bytes,
                local_bytes,
                file_mode,
                mode_change,
                is_symlink,
                is_binary: true,
                binary: Some(BinaryDiffInfo {
                    old_size,
                    new_size,
                    old_oid,
                    new_oid,
                }),
                is_conflicted,
                submodule: None,
                lfs: None,
                tracker: StageLineTracker::new(b"", b"", b""),
                hunks: Vec::new(),
                is_truncated: false,
                is_too_large: false,
            });
        }

        let tracker = StageLineTracker::new_with_whitespace(
            &vcs_bytes,
            &staged_bytes,
            &local_bytes,
            key.whitespace,
        );
        if token.is_stale() {
            return Err(EngineError::Cancelled);
        }
        let (mut hunks, is_truncated) = tracker.build_interactive_hunks(
            key.side == StageDiffSide::Staged,
            key.context,
            MAX_DIFF_LINES,
        );
        if token.is_stale() {
            return Err(EngineError::Cancelled);
        }

        // If conflicted and index stage 0 is absent, show the worktree conflict markers directly
        if is_conflicted && hunks.is_empty() && !local_bytes.is_empty() {
            let mut lines = Vec::new();
            for (idx, t) in String::from_utf8_lossy(&local_bytes)
                .lines()
                .enumerate()
                .take(MAX_DIFF_LINES)
            {
                if idx % 64 == 0 && token.is_stale() {
                    return Err(EngineError::Cancelled);
                }
                lines.push(DiffLine {
                    kind: if t.starts_with("<<<<<<<")
                        || t.starts_with("=======")
                        || t.starts_with(">>>>>>>")
                    {
                        DiffLineKind::Deleted
                    } else {
                        DiffLineKind::Context
                    },
                    old_lineno: Some(idx as u32 + 1),
                    new_lineno: Some(idx as u32 + 1),
                    text: t.trim_end_matches('\r').to_string(),
                    word_ranges: Vec::new(),
                });
            }
            let line_count = lines.len();
            hunks.push(StageDiffHunk {
                hunk: DiffHunk {
                    header: format!("@@ -1,{line_count} +1,{line_count} @@ (Merge Conflict)"),
                    lines,
                },
                block_indices: Vec::new(),
                line_meta: Vec::new(),
                has_mixed_range: false,
            });
        }

        Ok(ThreeDocStageDiff {
            key: key.clone(),
            vcs_exists,
            staged_exists,
            local_exists,
            vcs_bytes,
            staged_bytes,
            local_bytes,
            file_mode,
            mode_change,
            is_symlink,
            is_binary: false,
            binary: None,
            is_conflicted,
            submodule: None,
            lfs: None,
            tracker,
            hunks,
            is_truncated,
            is_too_large: false,
        })
    })
}
