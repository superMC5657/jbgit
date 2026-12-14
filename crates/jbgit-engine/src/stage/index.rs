use crate::stage_process;
use std::fs;
use std::path::Path;

use git2::{Delta, DiffOptions, IndexAddOption, IndexEntry, IndexTime, ObjectType, Repository};
use jbgit_core::{FileStatusKind, GIT_MODE_GITLINK, GIT_MODE_SYMLINK, StageTarget};

use crate::blob_reader::read_symlink_target_bytes;
use crate::error::EngineError;
use crate::pool::with_thread_repo;
use crate::probe::{RepoLocation, canonical_or_self};

use super::*;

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

pub(super) fn is_submodule_target(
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

pub(super) fn discard_submodule_gitlink(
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

pub(super) fn worktree_metadata(path: &Path) -> std::io::Result<Option<fs::Metadata>> {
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

pub(super) fn update_tracked_index(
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
