use crate::stage_process;
use std::fs;
use std::io::Write;
use std::path::{Component, Path};

use git2::build::CheckoutBuilder;
use git2::{
    Commit, Delta, DiffFindOptions, DiffOptions, IndexAddOption, IndexEntry, IndexTime, ObjectType,
    Repository, RepositoryState as Git2State, ResetType, Signature, SubmoduleIgnore,
    SubmoduleStatus,
};
use jbgit_core::{
    AmendCommitPreview, BinaryDiffInfo, DetailsKey, DiffContext, DiffHunk, DiffLine, DiffLineKind,
    EpochToken, FileChange, FileDiff, FileDiffKey, FileModeChange, FileStatusKind,
    GIT_MODE_EXECUTABLE, GIT_MODE_GITLINK, GIT_MODE_REGULAR, GIT_MODE_SYMLINK, LfsDiff,
    MAX_DIFF_LINES, Oid, StageDiffHunk, StageLineTracker, StageNodeKind, StageTarget,
    SubmoduleState, WhitespaceMode, parse_lfs_pointer,
};

use crate::blob_reader::{
    CheckedBlob, effective_worktree_mode, path_has_lfs_filter, path_needs_git_clean_filter,
    read_head_tree_path, read_index_entry, read_symlink_target_bytes, read_tree_path,
    read_worktree_path,
};
use crate::error::EngineError;
use crate::pool::{
    LARGE_INDEX_ENTRIES, copies_from_unmodified_allowed, delta_to_kind, with_thread_repo,
};
use crate::probe::{RepoLocation, canonical_or_self, to_core_oid};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StageDiffSide {
    Staged,
    Unstaged,
    AmendCommit,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StageDiffKey {
    pub path: String,
    pub old_path: Option<String>,
    pub side: StageDiffSide,
    pub context: DiffContext,
    pub whitespace: WhitespaceMode,
}

/// Read-only submodule pointer metadata shown instead of a text diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleDiffInfo {
    pub head_oid: Option<Oid>,
    pub index_oid: Option<Oid>,
    pub workdir_oid: Option<Oid>,
    pub state: SubmoduleState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreeDocStageDiff {
    pub key: StageDiffKey,
    pub vcs_exists: bool,
    pub staged_exists: bool,
    pub local_exists: bool,
    pub vcs_bytes: Vec<u8>,
    pub staged_bytes: Vec<u8>,
    pub local_bytes: Vec<u8>,
    pub file_mode: u32,
    pub mode_change: Option<FileModeChange>,
    pub is_symlink: bool,
    pub is_binary: bool,
    pub binary: Option<BinaryDiffInfo>,
    pub is_conflicted: bool,
    pub submodule: Option<SubmoduleDiffInfo>,
    pub lfs: Option<LfsDiff>,
    pub tracker: StageLineTracker,
    pub hunks: Vec<StageDiffHunk>,
    pub is_truncated: bool,
    pub is_too_large: bool,
}

impl ThreeDocStageDiff {
    pub fn is_symlink_or_typechange(&self) -> bool {
        self.is_symlink
            || self.file_mode == GIT_MODE_SYMLINK
            || self
                .mode_change
                .as_ref()
                .is_some_and(FileModeChange::is_typechange)
    }

    pub fn is_line_staging_disabled(&self) -> bool {
        self.submodule.is_some() || self.lfs.is_some() || self.is_symlink_or_typechange()
    }

    /// True when the file is untracked (absent from both `HEAD` and the index).
    pub fn is_untracked(&self) -> bool {
        !self.vcs_exists && !self.staged_exists
    }

    pub fn as_file_diff(&self) -> FileDiff {
        FileDiff {
            key: FileDiffKey {
                details: DetailsKey::single(Oid::ZERO),
                path: self.key.path.clone(),
                old_path: self.key.old_path.clone(),
                context: self.key.context,
                whitespace: self.key.whitespace,
            },
            hunks: self.hunks.iter().map(|h| h.hunk.clone()).collect(),
            is_binary: self.is_binary,
            binary: self.binary.clone(),
            is_truncated: self.is_truncated,
            is_too_large: self.is_too_large,
            lfs: self.lfs.clone(),
            mode_change: self.mode_change.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitPrecheckInfo {
    pub has_commit_hooks: bool,
    pub gpg_sign: bool,
    /// True when the repository has an active merge/rebase/cherry-pick/revert sequencer
    /// state that must go through native `git commit` CLI (multi-parent & state cleanup).
    pub has_sequencer_state: bool,
    pub user_name: Option<String>,
    pub user_email: Option<String>,
    pub has_remote: bool,
    /// Effective `core.commentChar` (defaults to `'#'`).
    pub comment_char: char,
    /// Loaded content of `commit.template` if configured and readable.
    pub commit_template: Option<String>,
    /// Auto-prepared message from `<git_dir>/MERGE_MSG` or `<git_dir>/SQUASH_MSG`.
    pub prepared_message: Option<String>,
}

impl Default for CommitPrecheckInfo {
    fn default() -> Self {
        Self {
            has_commit_hooks: false,
            gpg_sign: false,
            has_sequencer_state: false,
            user_name: None,
            user_email: None,
            has_remote: false,
            comment_char: '#',
            commit_template: None,
            prepared_message: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CommitRequest {
    pub message: String,
    pub amend: bool,
    pub signoff: bool,
    pub run_hooks: bool,
    pub allow_empty: bool,
    pub author_override: Option<String>,
    pub stage_all_tracked: bool,
    pub and_push: bool,
    /// When `true`, run pre-commit CRLF detection (`detect_crlf_commit_problem_sync`)
    /// and emit `EngineEvent::CommitCrlfWarning` instead of committing if risky files are found.
    pub check_crlf: bool,
    /// When `true`, set `git config core.autocrlf true` on the repository before committing.
    pub fix_autocrlf: bool,
    /// `None` = follow repo `commit.gpgsign`, `Some(true)` = `-S`, `Some(false)` = `--no-gpg-sign`.
    pub gpg_sign: Option<bool>,
}

/// Staged/commit-candidate text files containing CRLF (`\r\n`) when `core.autocrlf`
/// is not set to `true` or `input` (aligned with `GitCrlfProblemsDetector`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrlfProblem {
    pub files: Vec<String>,
}

/// Returns `true` when `core.autocrlf` already protects commits (`true` or `input`).
pub fn autocrlf_prevents_crlf_warning(value: Option<&str>) -> bool {
    value.is_some_and(|raw| {
        let v = raw.trim();
        v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("input")
    })
}

/// Returns `true` when `.gitattributes` explicitly configures line-ending handling
/// for a file (`text`, `crlf`, or `eol` attribute is set/unset/value rather than unspecified).
pub fn gitattributes_handles_crlf(
    text_attr: Option<&str>,
    crlf_attr: Option<&str>,
    eol_attr: Option<&str>,
) -> bool {
    let is_specified = |attr: Option<&str>| {
        attr.is_some_and(|v| {
            let t = v.trim();
            !t.is_empty() && !t.eq_ignore_ascii_case("unspecified")
        })
    };
    is_specified(eol_attr) || is_specified(text_attr) || is_specified(crlf_attr)
}

/// Returns `true` when `bytes` represents a non-binary, non-LFS text file containing `\r\n`.
pub fn bytes_contain_crlf_text(bytes: &[u8]) -> bool {
    if bytes.is_empty() || jbgit_core::is_binary_bytes(bytes) || parse_lfs_pointer(bytes).is_some()
    {
        return false;
    }
    bytes.windows(2).any(|w| w == b"\r\n")
}

/// Pre-commit CRLF risk detector (aligned with IntelliJ `GitCrlfProblemsDetector`).
///
/// Only checks when `core.autocrlf` is neither `true` nor `input`. Inspects staged
/// text files (plus tracked modified files when `stage_all_tracked` is true), skipping
/// binary files, LFS pointers, symlinks, submodules, and files whose `.gitattributes`
/// explicitly specifies `text`, `crlf`, or `eol`.
pub fn detect_crlf_commit_problem_sync(
    location: &RepoLocation,
    stage_all_tracked: bool,
) -> Result<Option<CrlfProblem>, EngineError> {
    const MAX_CRLF_SCAN_FILES: usize = 500;
    with_thread_repo(&location.git_dir, |repo| {
        let autocrlf = repo
            .config()
            .ok()
            .and_then(|c| c.get_string("core.autocrlf").ok());
        if autocrlf_prevents_crlf_warning(autocrlf.as_deref()) {
            return Ok(None);
        }

        let mut candidates: Vec<(String, bool)> = Vec::new(); // (path, read_from_workdir)
        let mut seen = std::collections::HashSet::new();

        // 1. Staged changes: HEAD -> Index
        let head_tree = repo.head().ok().and_then(|h| h.peel_to_tree().ok());
        let mut staged_opts = DiffOptions::new();
        staged_opts.include_typechange(true);
        let staged_diff =
            repo.diff_tree_to_index(head_tree.as_ref(), None, Some(&mut staged_opts))?;
        for delta in staged_diff.deltas() {
            if matches!(
                delta.status(),
                Delta::Added | Delta::Modified | Delta::Copied | Delta::Renamed
            ) && let Some(path) = delta.new_file().path()
            {
                let p = path.to_string_lossy().replace('\\', "/");
                if seen.insert(p.clone()) {
                    candidates.push((p, false));
                }
            }
        }

        // 2. If committing with `stage_all_tracked`, also check tracked worktree modifications.
        if stage_all_tracked {
            let mut wt_opts = DiffOptions::new();
            wt_opts.include_typechange(true);
            let wt_diff = repo.diff_index_to_workdir(None, Some(&mut wt_opts))?;
            for delta in wt_diff.deltas() {
                if matches!(
                    delta.status(),
                    Delta::Modified | Delta::Renamed | Delta::Copied
                ) && let Some(path) = delta.new_file().path()
                {
                    let p = path.to_string_lossy().replace('\\', "/");
                    if seen.insert(p.clone()) {
                        candidates.push((p, true));
                    } else if let Some(entry) = candidates.iter_mut().find(|(ep, _)| ep == &p) {
                        entry.1 = true;
                    }
                }
            }
        }

        let mut crlf_files = Vec::new();
        let attr_flags = git2::AttrCheckFlags::FILE_THEN_INDEX;
        for (path, from_workdir) in candidates.into_iter().take(MAX_CRLF_SCAN_FILES) {
            let rel = Path::new(&path);
            let text_attr = repo.get_attr(rel, "text", attr_flags).ok().flatten();
            let crlf_attr = repo.get_attr(rel, "crlf", attr_flags).ok().flatten();
            let eol_attr = repo.get_attr(rel, "eol", attr_flags).ok().flatten();
            if gitattributes_handles_crlf(text_attr, crlf_attr, eol_attr)
                || path_has_lfs_filter(repo, &path)
            {
                continue;
            }
            let blob = if from_workdir {
                read_worktree_path(&location.workdir, &path)?
            } else {
                read_index_entry(repo, &path).0
            };
            if blob.mode() == Some(GIT_MODE_SYMLINK) || blob.mode() == Some(GIT_MODE_GITLINK) {
                continue;
            }
            let (bytes_opt, _, is_bin) = blob.into_parts();
            if is_bin {
                continue;
            }
            if let Some(bytes) = bytes_opt
                && bytes_contain_crlf_text(&bytes)
            {
                crlf_files.push(path);
            }
        }

        if crlf_files.is_empty() {
            Ok(None)
        } else {
            crlf_files.sort();
            Ok(Some(CrlfProblem { files: crlf_files }))
        }
    })
}

/// Sets `core.autocrlf = true` in the repository's local Git configuration.
pub fn set_core_autocrlf_true_sync(location: &RepoLocation) -> Result<(), EngineError> {
    with_thread_repo(&location.git_dir, |repo| {
        let mut cfg = repo.config()?.open_level(git2::ConfigLevel::Local)?;
        cfg.set_bool("core.autocrlf", true)?;
        Ok(())
    })
}

/// Re-normalizes already-staged CRLF index blobs through `git hash-object --path`
/// after `core.autocrlf = true` has been enabled, preserving partial/hunk staging
/// without touching unstaged working-tree edits.
fn renormalize_staged_crlf_entries_sync(
    location: &RepoLocation,
    repo: &Repository,
) -> Result<(), EngineError> {
    let mut index = repo.index()?;
    index.read(true)?;

    let head_tree = repo.head().ok().and_then(|h| h.peel_to_tree().ok());
    let mut staged_opts = DiffOptions::new();
    staged_opts.include_typechange(true);
    let staged_diff =
        repo.diff_tree_to_index(head_tree.as_ref(), Some(&index), Some(&mut staged_opts))?;

    let mut paths = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for delta in staged_diff.deltas() {
        if matches!(
            delta.status(),
            Delta::Added | Delta::Modified | Delta::Copied | Delta::Renamed
        ) && let Some(path) = delta.new_file().path()
        {
            let p = path
                .to_str()
                .ok_or_else(|| {
                    EngineError::Other("Cannot renormalize a non-UTF-8 Git path".into())
                })?
                .to_owned();
            if seen.insert(p.clone()) {
                paths.push(p);
            }
        }
    }

    let attr_flags = git2::AttrCheckFlags::FILE_THEN_INDEX;
    let mut dirty = false;
    for path in paths {
        let rel = Path::new(&path);
        let text_attr = repo.get_attr(rel, "text", attr_flags)?;
        let crlf_attr = repo.get_attr(rel, "crlf", attr_flags)?;
        let eol_attr = repo.get_attr(rel, "eol", attr_flags)?;
        if gitattributes_handles_crlf(text_attr, crlf_attr, eol_attr) {
            continue;
        }
        let Some(mut entry) = index.get_path(rel, 0) else {
            continue;
        };
        if entry.mode == GIT_MODE_SYMLINK || entry.mode == GIT_MODE_GITLINK {
            continue;
        }
        if repo
            .odb()
            .ok()
            .and_then(|odb| odb.read_header(entry.id).ok())
            .is_some_and(|(sz, _)| sz > jbgit_core::MAX_DIFF_FILE_BYTES)
        {
            continue;
        }
        let Ok(blob) = repo.find_blob(entry.id) else {
            continue;
        };
        let content = blob.content();
        if !bytes_contain_crlf_text(content) {
            continue;
        }

        let new_oid = match hash_object_with_filters(location, &path, content) {
            Ok(oid) => oid,
            Err(EngineError::GitNotFound) => {
                // Never approximate an external conversion with a line-ending
                // substitution. Check staged rules too if attributes were edited.
                for flags in [attr_flags, git2::AttrCheckFlags::INDEX_ONLY] {
                    for name in ["filter", "working-tree-encoding"] {
                        let value = repo.get_attr_bytes(rel, name, flags)?;
                        if !matches!(
                            git2::AttrValue::from_bytes(value),
                            git2::AttrValue::Unspecified | git2::AttrValue::False
                        ) {
                            return Err(EngineError::Other(format!(
                                "Git is required to renormalize '{path}' with attribute '{name}'"
                            )));
                        }
                    }
                }
                let mut normalized = Vec::with_capacity(content.len());
                let mut i = 0;
                while i < content.len() {
                    if i + 1 < content.len() && content[i] == b'\r' && content[i + 1] == b'\n' {
                        normalized.push(b'\n');
                        i += 2;
                    } else {
                        normalized.push(content[i]);
                        i += 1;
                    }
                }
                repo.blob(&normalized)?
            }
            Err(e) => return Err(e),
        };
        if new_oid != entry.id {
            entry.id = new_oid;
            entry.ctime = IndexTime::new(0, 0);
            entry.mtime = IndexTime::new(0, 0);
            entry.file_size = 0;
            index.add(&entry)?;
            dirty = true;
        }
    }

    if dirty {
        index.write()?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct CommitOutcome {
    pub success: bool,
    pub commit_oid: Option<Oid>,
    pub short_sha: Option<String>,
    pub summary: String,
    /// On success, a nonempty value means HEAD advanced but the index needs recovery.
    pub error_output: Option<String>,
    pub and_push: bool,
    pub preserved_message: Option<String>,
}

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

struct ThreeDocPaths {
    head_path: String,
    staged_path: String,
    local_path: String,
}

#[cfg(test)]
thread_local! {
    /// Number of `HEAD -> index` source scans run on this thread (test probe).
    static HEAD_TO_INDEX_SOURCE_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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

fn find_index_to_workdir_rename_target(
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

fn hash_object_with_filters(
    location: &RepoLocation,
    rel_path: &str,
    bytes: &[u8],
) -> Result<git2::Oid, EngineError> {
    let git = crate::cli::require_git_executable()?;
    let mut cmd = crate::cli::non_interactive_std_write_command(&git, Some(&location.workdir));
    cmd.args(["hash-object", "-w", "--stdin", "--path", rel_path]);
    let out = stage_process::output(cmd, Some(bytes))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(EngineError::Other(format!(
            "git hash-object failed for '{rel_path}': {}",
            stderr.trim()
        )));
    }
    let hex = String::from_utf8_lossy(&out.stdout);
    git2::Oid::from_str(hex.trim()).map_err(EngineError::from)
}

/// Writes `new_staged_bytes` directly into `.git/objects` and `.git/index`, never touching
/// the working tree. Rejects symbolic links / type changes (`0o120000`, `0o160000`) and
/// routes files with active clean filters / `core.autocrlf` through `git hash-object --path`.
pub(crate) fn apply_stage_buffer_sync(
    location: &RepoLocation,
    path: &str,
    new_staged_bytes: &[u8],
    file_mode: u32,
    remove_from_index: bool,
) -> Result<(), EngineError> {
    if file_mode == GIT_MODE_SYMLINK || file_mode == GIT_MODE_GITLINK {
        return Err(EngineError::Other(
            "Line-level staging is not supported for symbolic links or type changes — stage or unstage the whole file instead."
                .to_string(),
        ));
    }

    let full = location.workdir.join(path);
    if fs::symlink_metadata(&full).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(EngineError::Other(
            "Line-level staging is not supported for symbolic links or type changes — stage or unstage the whole file instead."
                .to_string(),
        ));
    }

    // Never attach the temporary index to a worker's cached repository.
    let repo = &Repository::open(&location.git_dir)?;
    {
        let mut index = repo.index()?;
        index.read(true)?;
        let existing = index.get_path(Path::new(path), 0);
        let head_is_special = repo
            .head()
            .ok()
            .and_then(|h| h.peel_to_tree().ok())
            .and_then(|t| t.get_path(Path::new(path)).ok())
            .is_some_and(|e| {
                let m = e.filemode() as u32;
                m == GIT_MODE_SYMLINK || m == GIT_MODE_GITLINK
            });
        if existing
            .as_ref()
            .is_some_and(|e| e.mode == GIT_MODE_SYMLINK || e.mode == GIT_MODE_GITLINK)
            || head_is_special
        {
            return Err(EngineError::Other(
                "Line-level staging is not supported for symbolic links or type changes — stage or unstage the whole file instead."
                    .to_string(),
            ));
        }

        // External filters can take arbitrarily long. Only lock and snapshot
        // the latest real index once the filtered blob has been computed.
        let filtered =
            if !remove_from_index && path_needs_git_clean_filter(repo, path, new_staged_bytes) {
                Some(hash_object_with_filters(location, path, new_staged_bytes)?)
            } else {
                None
            };
        let private = PrivateIndex::acquire(location)?;
        let mut index = git2::Index::open(&private.path)?;
        repo.set_index(&mut index)?;
        index.read(true)?;
        let rel = Path::new(path);
        let current = index.get_path(rel, 0);
        let version = |entry: &IndexEntry| (entry.id, entry.mode, entry.flags_extended);
        if existing.as_ref().map(version) != current.as_ref().map(version)
            || (1..=3).any(|stage| index.get_path(rel, stage).is_some())
        {
            return Err(EngineError::Other(format!(
                "Index entry for '{path}' changed. Refresh the diff and retry."
            )));
        }
        if remove_from_index {
            index.remove_path(rel)?;
            index.write()?;
            return private.publish(location);
        }

        let mut entry = match existing {
            Some(existing) => existing,
            None => IndexEntry {
                ctime: IndexTime::new(0, 0),
                mtime: IndexTime::new(0, 0),
                dev: 0,
                ino: 0,
                mode: if file_mode == GIT_MODE_EXECUTABLE {
                    GIT_MODE_EXECUTABLE
                } else {
                    GIT_MODE_REGULAR
                },
                uid: 0,
                gid: 0,
                file_size: new_staged_bytes.len() as u32,
                id: git2::Oid::ZERO_SHA1,
                flags: 0,
                flags_extended: 0,
                path: path.as_bytes().to_vec(),
            },
        };
        if file_mode == GIT_MODE_EXECUTABLE || entry.mode == GIT_MODE_EXECUTABLE {
            entry.mode = GIT_MODE_EXECUTABLE;
        } else if entry.mode == 0 {
            entry.mode = GIT_MODE_REGULAR;
        }

        // Synthetic index content written by line/hunk staging never matches the
        // worktree file's cached stat metadata — zero out stat fields so native
        // `git diff` does not skip comparing index vs worktree when sizes coincide.
        entry.ctime = IndexTime::new(0, 0);
        entry.mtime = IndexTime::new(0, 0);
        entry.dev = 0;
        entry.ino = 0;
        entry.uid = 0;
        entry.gid = 0;
        entry.file_size = 0;

        if let Some(filtered_oid) = filtered {
            entry.id = filtered_oid;
            index.add(&entry)?;
        } else {
            index.add_frombuffer(&entry, new_staged_bytes)?;
        }
        index.write()?;
        private.publish(location)
    }
}

/// Compare against the diff (or the previous rollback) immediately before
/// replacing the file. Absence is distinct from an empty file.
pub(crate) fn apply_rollback_sync(
    location: &RepoLocation,
    path: &str,
    expected: Option<&[u8]>,
    replacement: Option<&[u8]>,
    file_mode: u32,
) -> Result<(), EngineError> {
    if !matches!(file_mode, GIT_MODE_REGULAR | GIT_MODE_EXECUTABLE) {
        return Err(EngineError::Other(
            "Rollback requires a regular file".into(),
        ));
    }
    crate::worktree_write::validate(Path::new(path))?;
    #[cfg(windows)]
    let _parents =
        crate::worktree_write::pin_parents(&location.workdir, Path::new(path), expected.is_none())?;
    let mut full = location.workdir.clone();
    let mut parts = Path::new(path).components().peekable();
    let changed = || {
        EngineError::Other(format!(
            "Cannot roll back '{path}': worktree changed. Refresh the diff and retry."
        ))
    };
    if parts.peek().is_none() {
        return Err(changed());
    }
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(changed());
        };
        full.push(name);
        if parts.peek().is_some() {
            match fs::symlink_metadata(&full) {
                Ok(meta) if meta.is_dir() && !is_link_or_reparse_point(&meta) => {}
                Ok(_) => return Err(changed()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && expected.is_none() => {
                    fs::create_dir(&full)?
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    let temp = if let Some(bytes) = replacement {
        let builder = tempfile::Builder::new();
        #[cfg(unix)]
        let mut builder = builder;
        #[cfg(unix)]
        if expected.is_none() {
            use std::os::unix::fs::PermissionsExt;
            // The creation mode is filtered by the user's umask.
            builder.permissions(fs::Permissions::from_mode(
                if file_mode == GIT_MODE_EXECUTABLE {
                    0o777
                } else {
                    0o666
                },
            ));
        }
        let mut file = builder.tempfile_in(full.parent().ok_or_else(changed)?)?;
        file.write_all(bytes)?;
        Some(file)
    } else {
        None
    };
    match (fs::symlink_metadata(&full), expected) {
        (Ok(meta), Some(bytes)) if meta.is_file() && !is_link_or_reparse_point(&meta) => {
            if meta.len() != bytes.len() as u64 || fs::read(&full)? != bytes {
                return Err(changed());
            }
            crate::worktree_write::check_link_count(&fs::File::open(&full)?)?;
        }
        (Err(e), None) if e.kind() == std::io::ErrorKind::NotFound => {}
        (Err(e), _) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => return Err(changed()),
    }
    let Some(expected) = expected else {
        if let Some(file) = temp {
            file.persist_noclobber(&full).map_err(|e| e.error)?;
        }
        return Ok(());
    };

    // A reader can still be looking at the old inode after an editor saved by
    // rename. Claim the actual directory entry and check that copy, including
    // for Undo's deletion. Never let a TempDir destructor remove user data.
    let dir = tempfile::Builder::new()
        .prefix(".jbgit-rollback-")
        .tempdir_in(full.parent().ok_or_else(changed)?)?;
    let backup = dir.path().join("original");
    #[cfg(windows)]
    if let Some(file) = temp {
        return replace_windows_file(&full, file, dir, expected);
    }
    fs::rename(&full, &backup)?;
    let dir = dir.keep();
    let result = (|| -> Result<(), EngineError> {
        let meta = fs::symlink_metadata(&backup)?;
        if !meta.is_file()
            || is_link_or_reparse_point(&meta)
            || meta.len() != expected.len() as u64
            || fs::read(&backup)? != expected
        {
            return Err(changed());
        }
        #[cfg(unix)]
        if let Some(file) = temp {
            crate::worktree_write::preserve_metadata(&backup, file.as_file())?;
            file.persist_noclobber(&full).map_err(|e| e.error)?;
        }
        Ok(())
    })();
    // A third writer may have recreated the path. Do not overwrite it even
    // during recovery. A hard link installs the original only if absent.
    if let Err(err) = &result
        && let Err(restore) = fs::hard_link(&backup, &full)
    {
        return Err(EngineError::Other(format!(
            "{err}. Cannot restore '{path}' ({restore}). Original retained at {}",
            backup.display()
        )));
    }
    fs::remove_file(&backup)?;
    fs::remove_dir(dir)?;
    result
}

/// ReplaceFile preserves the replaced file's ACL and named streams. Keep
/// the displaced file until its contents have been checked, even if the
/// Windows call fails partway through (e.g. ERROR_UNABLE_TO_MOVE_REPLACEMENT_2).
#[cfg(windows)]
fn replace_windows_file(
    full: &Path,
    file: tempfile::NamedTempFile,
    dir: tempfile::TempDir,
    expected: &[u8],
) -> Result<(), EngineError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;

    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let target = wide(full);
    let source = wide(file.path());
    let backup = dir.path().join("original");
    let saved = wide(&backup);
    // Close the replacement handle. ReplaceFile requests exclusive access.
    let file = file.into_temp_path();
    let dir = dir.keep();
    // SAFETY: all three names are live, NUL-terminated UTF-16 buffers.
    let ok = unsafe {
        ReplaceFileW(
            target.as_ptr(),
            source.as_ptr(),
            saved.as_ptr(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        if fs::remove_dir(&dir).is_err() {
            return Err(EngineError::Other(format!(
                "Replacement failed ({err}). Check recovery files in {}",
                dir.display()
            )));
        }
        return Err(err.into());
    }
    // The temp name no longer belongs to us.
    let mut file = file;
    file.disable_cleanup(true);
    let matches = fs::symlink_metadata(&backup).is_ok_and(|m| {
        m.is_file() && !is_link_or_reparse_point(&m) && m.len() == expected.len() as u64
    }) && fs::read(&backup).is_ok_and(|bytes| bytes == expected);
    if !matches {
        // Do not discard a second concurrent save even during recovery.
        let displaced = dir.join("displaced");
        let recovery = fs::rename(full, &displaced).and_then(|_| fs::hard_link(&backup, full));
        if recovery.is_ok() {
            let _ = fs::remove_file(&backup);
        }
        return Err(EngineError::Other(format!(
            "Worktree changed during rollback. Recovery files retained in {}",
            dir.display()
        )));
    }
    fs::remove_file(backup)?;
    fs::remove_dir(dir)?;
    Ok(())
}

pub(crate) fn write_worktree_buffer_sync(
    location: &RepoLocation,
    path: &str,
    new_local_bytes: &[u8],
) -> Result<(), EngineError> {
    crate::worktree_write::save_conflict(
        &location.workdir,
        Path::new(path),
        Some(new_local_bytes),
    )?;
    Ok(())
}

/// Removes `path` from the working tree (ignoring missing files) and, when
/// `stage` is true, clears both conflict stages (`:1`/`:2`/`:3`) and stage 0
/// from the index so a Delete/Modify or Both-Deleted conflict is resolved.
pub(crate) fn remove_conflict_path_sync(
    location: &RepoLocation,
    path: &str,
    stage: bool,
) -> Result<(), EngineError> {
    crate::worktree_write::save_conflict(&location.workdir, Path::new(path), None)?;
    if stage {
        with_thread_repo(&location.git_dir, |repo| {
            let mut index = repo.index()?;
            index.read(true)?;
            let rel = Path::new(path);
            let _ = index.conflict_remove(rel);
            let _ = index.remove_path(rel);
            index.write()?;
            Ok(())
        })?;
    }
    Ok(())
}

fn stage_symlink_entry(
    index: &mut git2::Index,
    rel: &Path,
    full: &Path,
    rel_str: &str,
) -> Result<(), EngineError> {
    let target_bytes = read_symlink_target_bytes(full)?;
    let entry = IndexEntry {
        ctime: IndexTime::new(0, 0),
        mtime: IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode: GIT_MODE_SYMLINK,
        uid: 0,
        gid: 0,
        file_size: target_bytes.len() as u32,
        id: git2::Oid::ZERO_SHA1,
        flags: 0,
        flags_extended: 0,
        path: rel_str.as_bytes().to_vec(),
    };
    index.add_frombuffer(&entry, &target_bytes)?;
    // Ensure index reflects the symlink path cleanly if an older non-link entry existed.
    debug_assert_eq!(
        index.get_path(rel, 0).map(|e| e.mode),
        Some(GIT_MODE_SYMLINK)
    );
    Ok(())
}

fn is_submodule_target(
    repo: &Repository,
    index: &git2::Index,
    rel: &Path,
    full: &Path,
    trimmed: &str,
) -> bool {
    if trimmed.is_empty()
        || !rel
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return false;
    }
    index.get_path(rel, 0).map(|e| e.mode) == Some(GIT_MODE_GITLINK)
        || repo.find_submodule(trimmed).is_ok()
        || (full.is_dir() && full.join(".git").exists())
}

const ATTR_FLAGS: git2::AttrCheckFlags =
    git2::AttrCheckFlags::FILE_THEN_INDEX.union(git2::AttrCheckFlags::NO_SYSTEM);

/// Returns `true` when `path` has an external clean-filter driver (`filter=...`)
/// or `working-tree-encoding` configured in `.gitattributes` that libgit2's
/// `index.add_path` / `index.update_all` cannot execute.
fn path_has_external_clean_filter(repo: &Repository, path: &str) -> bool {
    let rel = Path::new(path);
    let has_string_attr = |name: &str| {
        matches!(
            git2::AttrValue::from_string(repo.get_attr(rel, name, ATTR_FLAGS).ok().flatten()),
            git2::AttrValue::String(s) if !s.is_empty()
        )
    };
    has_string_attr("filter") || has_string_attr("working-tree-encoding")
}

fn dir_has_external_clean_filter(repo: &Repository, workdir: &Path, dir_rel: &str) -> bool {
    let start = workdir.join(dir_rel);
    let mut stack = vec![(start, dir_rel.to_string())];
    let mut visited = 0usize;
    while let Some((dir, rel_prefix)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > 4096 {
                return true;
            }
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let child_rel = if rel_prefix.is_empty() {
                name.to_string_lossy().into_owned()
            } else {
                format!("{rel_prefix}/{}", name.to_string_lossy())
            };
            if meta.file_type().is_dir() {
                stack.push((path, child_rel));
            } else if path_has_external_clean_filter(repo, &child_rel) {
                return true;
            }
        }
    }
    false
}

fn tracked_worktree_changes_need_git_clean_filter(repo: &Repository) -> bool {
    let mut opts = DiffOptions::new();
    opts.include_typechange(true);
    let Ok(diff) = repo.diff_index_to_workdir(None, Some(&mut opts)) else {
        return false;
    };
    for delta in diff.deltas() {
        if matches!(delta.status(), Delta::Modified | Delta::Typechange)
            && let Some(p) = delta.new_file().path()
        {
            let rel = p.to_string_lossy().replace('\\', "/");
            if path_has_external_clean_filter(repo, &rel) {
                return true;
            }
        }
    }
    false
}

fn git_add_literal_paths_sync(
    location: &RepoLocation,
    paths: &[String],
) -> Result<(), EngineError> {
    if paths.is_empty() {
        return Ok(());
    }
    let git = crate::cli::require_git_executable()?;
    let (args, stdin_payload) = crate::cli::prepare_pathspec_args(
        vec!["--literal-pathspecs".to_string(), "add".to_string()],
        paths,
    );
    let mut cmd = crate::cli::non_interactive_std_write_command(&git, Some(&location.workdir));
    cmd.args(&args);
    run_git_add(location, cmd, stdin_payload.as_deref(), None)
}

fn git_add_update_tracked_sync(
    location: &RepoLocation,
    index_path: Option<&Path>,
) -> Result<(), EngineError> {
    let git = crate::cli::require_git_executable()?;
    let mut cmd = crate::cli::non_interactive_std_write_command(&git, Some(&location.workdir));
    cmd.args(["add", "-u"]);
    run_git_add(location, cmd, None, index_path)
}

/// Never let a cancellable child own the real index.lock. Its lock lives
/// beside the private index and is removed with that transaction only.
fn run_git_add(
    location: &RepoLocation,
    mut cmd: std::process::Command,
    input: Option<&[u8]>,
    index_path: Option<&Path>,
) -> Result<(), EngineError> {
    let private;
    let path = if let Some(path) = index_path {
        private = None;
        path
    } else {
        private = Some(PrivateIndex::acquire(location)?);
        &private.as_ref().expect("acquired index").path
    };
    cmd.env("GIT_DIR", &location.git_dir)
        .env("GIT_WORK_TREE", &location.workdir)
        .env("GIT_INDEX_FILE", path);
    let out = stage_process::output(cmd, input)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(EngineError::Other(if stderr.is_empty() {
            format!("git add failed with status {}", out.status)
        } else {
            stderr
        }));
    }
    if let Some(index) = private {
        index.publish(location)?;
    }
    Ok(())
}

fn stage_submodule_gitlink(
    location: &RepoLocation,
    repo: &Repository,
    trimmed: &str,
) -> Result<(), EngineError> {
    match crate::cli::require_git_executable() {
        Ok(git) => {
            let mut cmd =
                crate::cli::non_interactive_std_write_command(&git, Some(&location.workdir));
            cmd.args(["--literal-pathspecs", "add", "--", trimmed]);
            return run_git_add(location, cmd, None, None);
        }
        Err(EngineError::GitNotFound) => {}
        Err(e) => return Err(e),
    }
    // Reload libgit2's cached in-memory index from disk so prior external `git add`
    // writes (earlier submodules or clean-filtered files) are not clobbered.
    repo.index()?.read(true)?;
    let mut sub = repo.find_submodule(trimmed)?;
    sub.add_to_index(true)?;
    Ok(())
}

fn discard_submodule_gitlink(
    location: &RepoLocation,
    repo: &Repository,
    trimmed: &str,
) -> Result<(), EngineError> {
    let git = crate::cli::require_git_executable()?;
    // First try `git submodule update -- <path>` which restores the index-recorded pointer commit.
    let mut cmd = crate::cli::non_interactive_std_write_command(&git, Some(&location.workdir));
    cmd.env("GIT_DIR", &location.git_dir)
        .env("GIT_WORK_TREE", &location.workdir)
        .args(["--literal-pathspecs", "submodule", "update", "--", trimmed]);
    if stage_process::output(cmd, None)?.status.success() {
        return Ok(());
    }
    // Fallback: detach submodule HEAD directly to the recorded gitlink OID in index/HEAD.
    let index = repo.index()?;
    let target_oid = index
        .get_path(Path::new(trimmed), 0)
        .filter(|e| e.mode == GIT_MODE_GITLINK)
        .map(|e| e.id)
        .or_else(|| {
            repo.head()
                .ok()
                .and_then(|h| h.peel_to_tree().ok())
                .and_then(|t| t.get_path(Path::new(trimmed)).ok())
                .map(|e| e.id())
        });
    if let Some(oid) = target_oid {
        let sub_dir = location.workdir.join(trimmed);
        // Never let cwd discovery walk up into the superproject.
        let sub = Repository::open_ext(
            &sub_dir,
            git2::RepositoryOpenFlags::NO_SEARCH,
            std::iter::empty::<&Path>(),
        )?;
        if !sub
            .workdir()
            .is_some_and(|wd| canonical_or_self(wd) == canonical_or_self(&sub_dir))
        {
            return Err(EngineError::Other(format!(
                "Not an initialized submodule: {trimmed}"
            )));
        }
        let mut cmd = crate::cli::non_interactive_std_write_command(&git, Some(&sub_dir));
        cmd.env("GIT_DIR", sub.path())
            .env("GIT_WORK_TREE", &sub_dir)
            .args(["checkout", "--detach", &oid.to_string(), "--"]);
        let out = stage_process::output(cmd, None)?;
        if out.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(EngineError::Other(if stderr.is_empty() {
            format!("Failed to discard submodule pointer '{trimmed}'")
        } else {
            stderr
        }));
    }
    Ok(())
}

fn worktree_metadata(path: &Path) -> std::io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn stage_targets_sync(
    location: &RepoLocation,
    targets: &[StageTarget],
) -> Result<(), EngineError> {
    with_thread_repo(&location.git_dir, |repo| {
        let mut index = repo.index()?;
        index.read(true)?;
        let mut index_dirty = false;
        let mut cli_add_paths: Vec<String> = Vec::new();
        let mut submodule_paths: Vec<String> = Vec::new();
        for t in targets {
            let trimmed = t.path.trim_end_matches(std::path::is_separator);
            let rel = Path::new(trimmed);
            let full = location.workdir.join(rel);
            if t.is_submodule || is_submodule_target(repo, &index, rel, &full, trimmed) {
                submodule_paths.push(trimmed.to_string());
                continue;
            }
            match worktree_metadata(&full)? {
                Some(meta) if meta.file_type().is_symlink() => {
                    // Use libgit2 `add_path` when it preserves mode `0o120000`, otherwise
                    // stage the raw link target directly (e.g. dangling symlinks or Windows
                    // with `core.symlinks = false`).
                    let staged_as_symlink = index.add_path(rel).is_ok()
                        && index.get_path(rel, 0).map(|e| e.mode) == Some(GIT_MODE_SYMLINK);
                    if !staged_as_symlink {
                        stage_symlink_entry(&mut index, rel, &full, trimmed)?;
                    }
                    index_dirty = true;
                }
                Some(meta) if meta.file_type().is_dir() => {
                    if trimmed.contains(['[', ']', '*', '?'])
                        || dir_has_external_clean_filter(repo, &location.workdir, trimmed)
                    {
                        cli_add_paths.push(trimmed.to_string());
                    } else {
                        index.add_all([trimmed], IndexAddOption::DEFAULT, None)?;
                        index_dirty = true;
                    }
                }
                Some(_) => {
                    if path_has_external_clean_filter(repo, trimmed) {
                        cli_add_paths.push(trimmed.to_string());
                    } else {
                        index.add_path(rel)?;
                        index_dirty = true;
                    }
                }
                None => {
                    index.remove_path(rel)?;
                    index_dirty = true;
                }
            }
            if let Some(old) = &t.old_path {
                let old_trimmed = old.trim_end_matches(std::path::is_separator);
                let old_full = location.workdir.join(old_trimmed);
                if worktree_metadata(&old_full)?.is_none() {
                    index.remove_path(Path::new(old_trimmed))?;
                    index_dirty = true;
                }
            }
        }
        if index_dirty {
            index.write()?;
        }
        drop(index);
        let ran_external_git = !cli_add_paths.is_empty() || !submodule_paths.is_empty();
        if !cli_add_paths.is_empty() {
            git_add_literal_paths_sync(location, &cli_add_paths)?;
        }
        for sub in submodule_paths {
            stage_submodule_gitlink(location, repo, &sub)?;
        }
        if ran_external_git {
            repo.index()?.read(true)?;
        }
        Ok(())
    })
}

pub(crate) fn stage_all_tracked_sync(location: &RepoLocation) -> Result<(), EngineError> {
    with_thread_repo(&location.git_dir, |repo| {
        update_tracked_index(location, repo, None)
    })
}

fn update_tracked_index(
    location: &RepoLocation,
    repo: &Repository,
    index_path: Option<&Path>,
) -> Result<(), EngineError> {
    if tracked_worktree_changes_need_git_clean_filter(repo) {
        git_add_update_tracked_sync(location, index_path)?;
        repo.index()?.read(true)?;
        return Ok(());
    }
    let mut index = repo.index()?;
    index.read(true)?;
    index.update_all(["*"], None)?;
    index.write()?;
    Ok(())
}

fn tree_entry_to_index_entry(path: &str, entry: &git2::TreeEntry<'_>) -> IndexEntry {
    IndexEntry {
        ctime: IndexTime::new(0, 0),
        mtime: IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode: entry.filemode() as u32,
        uid: 0,
        gid: 0,
        file_size: 0,
        id: entry.id(),
        flags: 0,
        flags_extended: 0,
        path: path.as_bytes().to_vec(),
    }
}

fn restore_subtree(
    repo: &Repository,
    entries: &mut Vec<IndexEntry>,
    prefix: &str,
    oid: git2::Oid,
) -> Result<(), EngineError> {
    let mut pending = vec![(prefix.to_owned(), oid)];
    while let Some((parent, oid)) = pending.pop() {
        for entry in repo.find_tree(oid)?.iter() {
            let path = format!("{parent}/{}", entry.name()?);
            match entry.kind() {
                Some(ObjectType::Tree) => pending.push((path, entry.id())),
                Some(ObjectType::Blob | ObjectType::Commit) => {
                    entries.push(tree_entry_to_index_entry(&path, &entry))
                }
                _ => {}
            }
        }
    }
    Ok(())
}

pub(crate) fn unstage_targets_sync(
    location: &RepoLocation,
    targets: &[StageTarget],
) -> Result<(), EngineError> {
    with_thread_repo(&location.git_dir, |repo| {
        let mut paths = std::collections::BTreeSet::new();
        for target in targets {
            // A copy's source is display metadata, not part of the change.
            let old = target
                .old_path
                .as_deref()
                .filter(|_| target.status_kind == FileStatusKind::Renamed);
            for path in std::iter::once(target.path.as_str()).chain(old) {
                let path = path.trim_end_matches(std::path::is_separator);
                if !path.is_empty() {
                    paths.insert(path);
                }
            }
        }
        if paths.is_empty() {
            return Ok(());
        }
        let private = PrivateIndex::acquire(location)?;
        // A standalone index is byte-sorted even on case-insensitive worktrees.
        let mut index = git2::Index::open(&private.path)?;
        let head = match repo.head() {
            Ok(head) => Some(head.peel_to_tree()?),
            Err(e) if e.code() == git2::ErrorCode::UnbornBranch => None,
            Err(e) => return Err(e.into()),
        };
        let mut restored = Vec::new();
        let mut bulk = paths.len() > 32;
        for &path in &paths {
            if path
                .match_indices('/')
                .any(|(i, _)| paths.contains(&path[..i]))
            {
                continue;
            }
            bulk |= index.find_prefix(format!("{path}/")).is_ok();
            let Some(tree) = &head else { continue };
            match tree.get_path(Path::new(path)) {
                Ok(entry) if entry.kind() == Some(ObjectType::Tree) => {
                    bulk = true;
                    restore_subtree(repo, &mut restored, path, entry.id())?;
                }
                Ok(entry) => restored.push(tree_entry_to_index_entry(path, &entry)),
                Err(e) if e.code() == git2::ErrorCode::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }

        if bulk {
            // libgit2 stores a sorted vector. Pop from its end (not remove_dir,
            // which repeatedly shifts the suffix), preserving resolve-undo data.
            let selected: rustc_hash::FxHashSet<_> = paths.iter().map(|p| p.as_bytes()).collect();
            for n in (0..index.len()).rev() {
                let entry = index
                    .get(n)
                    .ok_or_else(|| EngineError::Other("Missing index entry".into()))?;
                #[cfg(unix)]
                let path = {
                    use std::os::unix::ffi::OsStrExt;
                    Path::new(std::ffi::OsStr::from_bytes(&entry.path))
                };
                #[cfg(windows)]
                let path = Path::new(
                    std::str::from_utf8(&entry.path)
                        .map_err(|e| EngineError::Other(e.to_string()))?,
                );
                index.remove(path, i32::from((entry.flags >> 12) & 3))?;
                if !selected.contains(entry.path.as_slice())
                    && !entry
                        .path
                        .iter()
                        .enumerate()
                        .any(|(i, &b)| b == b'/' && selected.contains(&entry.path[..i]))
                {
                    restored.push(entry);
                }
            }
            // Append in Git byte order, with conflict stages ordered within each path.
            restored.sort_unstable_by(|a, b| {
                a.path
                    .cmp(&b.path)
                    .then_with(|| (a.flags & 0x3000).cmp(&(b.flags & 0x3000)))
            });
        } else {
            for path in paths {
                index.remove_path(Path::new(path))?;
            }
        }
        let expected = index.len() + restored.len();
        for entry in restored {
            index.add(&entry)?;
        }
        if index.len() != expected {
            return Err(EngineError::Other(
                "Unstage would overwrite an unselected index entry".into(),
            ));
        }
        index.write()?;
        private.publish(location)
    })
}

pub(crate) fn is_link_or_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn remove_symlink_entry(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        // Directory symlinks & NTFS junctions require `remove_dir` on Windows;
        // file symlinks require `remove_file`. Neither follows the target.
        fs::remove_file(path).or_else(|_| fs::remove_dir(path))
    }
    #[cfg(not(windows))]
    {
        fs::remove_file(path)
    }
}

fn discard_untracked_directory(workdir: &Path, rel: &Path) -> Result<(), EngineError> {
    // A collapsed row is only a hint. Re-enumerate eligible leaves, never
    // recursively delete a directory that may also contain private files.
    let repo = Repository::open(workdir)?;
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(true)
        .include_ignored(false)
        .recurse_untracked_dirs(true)
        .disable_pathspec_match(true)
        .pathspec(rel);
    let mut dirs = std::collections::BTreeSet::new();
    for entry in repo.statuses(Some(&mut opts))?.iter() {
        if entry.status() != git2::Status::WT_NEW {
            continue;
        }
        let path = entry.path()?;
        let leaf = Path::new(path);
        if path.ends_with('/') || !leaf.starts_with(rel) || leaf == rel {
            continue;
        }
        remove_checked_path(workdir, path, false, None)?;
        dirs.extend(
            leaf.ancestors()
                .skip(1)
                .take_while(|p| p.starts_with(rel))
                .map(Path::to_owned),
        );
    }
    // Children sort after their parents. Leave nonempty ancestors intact.
    for dir in dirs.into_iter().rev() {
        match fs::remove_dir(workdir.join(dir)) {
            Ok(()) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::NotFound
                ) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Safely deletes an untracked file, symlink, or directory within `workdir` without
/// ever traversing parent symlinks or following external links.
pub(crate) fn safe_remove_untracked_path(
    workdir: &Path,
    rel_path: &str,
) -> Result<(), EngineError> {
    remove_checked_path(workdir, rel_path, true, None)
}

fn remove_checked_path(
    workdir: &Path,
    rel_path: &str,
    allow_directory: bool,
    untracked: Option<(&Repository, &git2::Index)>,
) -> Result<(), EngineError> {
    let trimmed = rel_path.trim_end_matches(std::path::is_separator);
    if trimmed.is_empty() {
        return Err(EngineError::Other(
            "Refusing to discard empty path".to_string(),
        ));
    }
    let rel = Path::new(trimmed);
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => parts.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(EngineError::Other(format!(
                    "Refusing to discard path outside workdir: '{rel_path}'"
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(EngineError::Other(format!(
            "Refusing to discard repository root: '{rel_path}'"
        )));
    }

    let canon_workdir = canonical_or_self(workdir);
    let mut cursor = canon_workdir.clone();
    for &seg in &parts[..parts.len() - 1] {
        cursor.push(seg);
        let Some(meta) = worktree_metadata(&cursor)? else {
            return Ok(());
        };
        if is_link_or_reparse_point(&meta) {
            return Err(EngineError::Other(format!(
                "Refusing to traverse symlinked parent while discarding '{rel_path}'"
            )));
        }
    }

    let full = cursor.join(parts[parts.len() - 1]);
    let canon_parent = canonical_or_self(&cursor);
    if !canon_parent.starts_with(&canon_workdir) {
        return Err(EngineError::Other(format!(
            "Refusing to discard path outside workdir: '{rel_path}'"
        )));
    }

    let Some(meta) = worktree_metadata(&full)? else {
        return Ok(());
    };
    if rel_path.ends_with(std::path::is_separator)
        && (!meta.is_dir() || is_link_or_reparse_point(&meta))
    {
        return Err(EngineError::Other(format!(
            "Refusing to discard '{rel_path}': expected a directory."
        )));
    }
    if let Some((repo, index)) = untracked
        && (repo.status_should_ignore(rel)?
            || (0..=3).any(|stage| index.get_path(rel, stage).is_some()))
    {
        return Err(EngineError::Other(format!(
            "Refusing to discard '{rel_path}': it is now ignored or tracked."
        )));
    }
    if is_link_or_reparse_point(&meta) {
        remove_symlink_entry(&full)?;
    } else if meta.file_type().is_dir() {
        if allow_directory {
            discard_untracked_directory(workdir, rel)?;
        } else {
            return Err(EngineError::Other(format!(
                "Expected a file at '{rel_path}'"
            )));
        }
    } else {
        fs::remove_file(&full)?;
    }
    Ok(())
}

pub(crate) fn discard_targets_sync(
    location: &RepoLocation,
    targets: &[StageTarget],
) -> Result<(), EngineError> {
    with_thread_repo(&location.git_dir, |repo| {
        let mut index = repo.index()?;
        index.read(true)?;
        let mut tracked_paths = Vec::new();
        let mut submodule_paths = Vec::new();
        for t in targets {
            let trimmed = t.path.trim_end_matches(std::path::is_separator);
            let rel = Path::new(trimmed);
            let full = location.workdir.join(rel);
            if t.is_submodule || is_submodule_target(repo, &index, rel, &full, trimmed) {
                submodule_paths.push(trimmed.to_string());
            } else if t.group_kind == StageNodeKind::Untracked
                || t.status_kind == FileStatusKind::Untracked
            {
                remove_checked_path(&location.workdir, &t.path, true, Some((repo, &index)))?;
            } else if let Some(old) = &t.old_path {
                let old_trimmed = old.trim_end_matches(std::path::is_separator);
                if !old_trimmed.is_empty() && old_trimmed != trimmed {
                    tracked_paths.push(old_trimmed.to_string());
                    if index.get_path(rel, 0).is_some() {
                        tracked_paths.push(trimmed.to_string());
                    } else {
                        safe_remove_untracked_path(&location.workdir, trimmed)?;
                    }
                } else {
                    tracked_paths.push(trimmed.to_string());
                }
            } else {
                tracked_paths.push(trimmed.to_string());
            }
        }
        drop(index);
        if !tracked_paths.is_empty() {
            let mut index = repo.index()?;
            let mut opts = CheckoutBuilder::new();
            opts.force().disable_pathspec_match(true);
            for p in &tracked_paths {
                opts.path(p);
            }
            repo.checkout_index(Some(&mut index), Some(&mut opts))?;
        }
        for sub in submodule_paths {
            discard_submodule_gitlink(location, repo, &sub)?;
        }
        Ok(())
    })
}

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

struct CommitInputs<'repo> {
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

/// Only the sentinel is shared with other Git processes. Git and hooks can
/// rewrite the private index (and its own .lock) without replacing our lock.
pub(crate) struct PrivateIndex {
    #[cfg(unix)]
    lock: tempfile::NamedTempFile,
    #[cfg(windows)]
    _lock: fs::File,
    dir: tempfile::TempDir,
    path: std::path::PathBuf,
}

impl PrivateIndex {
    fn acquire(location: &RepoLocation) -> Result<Self, EngineError> {
        // Windows ReOpenFile reopens a handle even when the name has
        // changed. Bind deletion to the original object instead of its path.
        #[cfg(windows)]
        let lock = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_READ,
            };
            fs::File::options()
                .write(true)
                .create_new(true)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
                .open(location.git_dir.join("index.lock"))?
        };
        #[cfg(unix)]
        let lock = tempfile::Builder::new()
            .prefix("index.lock")
            .rand_bytes(0)
            .tempfile_in(&location.git_dir)?;
        let dir = tempfile::Builder::new()
            .prefix("jbgit-index-")
            .tempdir_in(&location.git_dir)?;
        let path = dir.path().join("index");
        if path.to_str().is_none() {
            return Err(EngineError::Other(
                "Cannot represent GIT_INDEX_FILE as UTF-8".into(),
            ));
        }
        let original = location.git_dir.join("index");
        match fs::copy(&original, &path) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !original.try_exists()? => {
                // An unborn repository may have no index. Git treats a zero-byte
                // file as corrupt, so initialize a valid empty index privately.
                git2::Index::open(&path)?.write()?;
            }
            Err(e) => return Err(e.into()),
        }
        Ok(Self {
            #[cfg(windows)]
            _lock: lock,
            #[cfg(unix)]
            lock,
            dir,
            path,
        })
    }

    fn publish(&self, location: &RepoLocation) -> Result<(), EngineError> {
        #[cfg(unix)]
        self.lock.reopen()?;
        fs::rename(&self.path, location.git_dir.join("index"))?;
        Ok(())
    }
}

#[cfg(unix)]
impl Drop for PrivateIndex {
    fn drop(&mut self) {
        // Do not unlink an unrelated file if the sentinel was replaced.
        if self.lock.reopen().is_err() {
            self.lock.disable_cleanup(true);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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

        let err =
            undo_last_commit_sync(&loc).expect_err("must refuse undoing detached root commit");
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
}
