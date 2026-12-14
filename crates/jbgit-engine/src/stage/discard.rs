use std::fs;
use std::path::{Component, Path};

use git2::Repository;
use git2::build::CheckoutBuilder;
use jbgit_core::{FileStatusKind, StageNodeKind, StageTarget};

use crate::error::EngineError;
use crate::pool::with_thread_repo;
use crate::probe::{RepoLocation, canonical_or_self};

use super::*;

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
