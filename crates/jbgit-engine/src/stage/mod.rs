mod buffer;
mod commit;
mod crlf;
mod diff;
mod discard;
mod index;
#[cfg(test)]
mod tests;

pub(crate) use buffer::*;
pub use commit::*;
pub use crlf::*;
pub(crate) use diff::*;
pub(crate) use discard::*;
pub(crate) use index::*;

use std::fs;

use jbgit_core::{
    BinaryDiffInfo, DetailsKey, DiffContext, FileDiff, FileDiffKey, FileModeChange,
    GIT_MODE_SYMLINK, LfsDiff, Oid, StageDiffHunk, StageLineTracker, SubmoduleState,
    WhitespaceMode,
};

use crate::error::EngineError;
use crate::probe::RepoLocation;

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
