use crate::stage_process;
use std::fs;
use std::io::Write;
use std::path::{Component, Path};

use git2::{IndexEntry, IndexTime, Repository};
use jbgit_core::{GIT_MODE_EXECUTABLE, GIT_MODE_GITLINK, GIT_MODE_REGULAR, GIT_MODE_SYMLINK};

use crate::blob_reader::path_needs_git_clean_filter;
use crate::error::EngineError;
use crate::pool::with_thread_repo;
use crate::probe::RepoLocation;

use super::*;

pub(super) fn hash_object_with_filters(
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
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, ReplaceFileW};

    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let publish = |path: &Path| {
        // SAFETY: both buffers remain live for the call. Zero flags prohibit
        // replacing an existing destination, including on non-NTFS volumes.
        if unsafe { MoveFileExW(wide(path).as_ptr(), wide(full).as_ptr(), 0) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    };
    // ReplaceFileW can overwrite a save made between moving the old file
    // aside and installing the replacement. Run it on a private path, then
    // publish only if the editor has not recreated the worktree entry.
    let claimed = dir.path().join("claimed");
    let target = wide(&claimed);
    let source = wide(file.path());
    let backup = dir.path().join("original");
    let saved = wide(&backup);
    // Close the replacement handle. ReplaceFile requests exclusive access.
    let file = file.into_temp_path();
    fs::rename(full, &claimed)?;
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
        let original = if backup.exists() { &backup } else { &claimed };
        if publish(original)
            .and_then(|_| fs::remove_dir(&dir))
            .is_err()
        {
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
    let (chosen, unused) = if matches {
        (&claimed, &backup)
    } else {
        (&backup, &claimed)
    };
    if let Err(err) = publish(chosen) {
        return Err(EngineError::Other(format!(
            "Cannot publish rollback ({err}). Recovery files retained in {}",
            dir.display()
        )));
    }
    fs::remove_file(unused)?;
    fs::remove_dir(dir)?;
    if !matches {
        return Err(EngineError::Other(
            "Worktree changed during rollback".into(),
        ));
    }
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
