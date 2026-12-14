use std::collections::HashSet;
use std::path::PathBuf;

/// Copies ignored / untracked files matching `<src_workdir>/.worktreeinclude`
/// into `dest_workdir` after `git worktree add` succeeds (never overwriting
/// existing files in the newly created working tree).
pub fn apply_worktreeinclude_sync(
    src_workdir: &std::path::Path,
    dest_workdir: &std::path::Path,
) -> Vec<String> {
    let include_file = src_workdir.join(".worktreeinclude");
    let Ok(rules_text) = std::fs::read_to_string(&include_file) else {
        return Vec::new();
    };
    if rules_text.trim().is_empty() || !dest_workdir.is_dir() {
        return Vec::new();
    }

    let repo = git2::Repository::discover(src_workdir).ok();
    let tracked_paths: HashSet<String> = repo
        .as_ref()
        .and_then(|r| r.index().ok())
        .map(|idx| {
            idx.iter()
                .map(|e| String::from_utf8_lossy(&e.path).replace('\\', "/"))
                .collect()
        })
        .unwrap_or_default();

    let mut candidates = Vec::new();
    collect_worktreeinclude_candidates(
        src_workdir,
        src_workdir,
        0,
        &rules_text,
        &tracked_paths,
        &mut candidates,
    );
    let matched = jbgit_core::match_worktreeinclude_paths(&rules_text, &candidates);
    let mut copied = Vec::new();
    for rel in matched {
        if tracked_paths.contains(&rel) {
            continue;
        }
        let src = src_workdir.join(&rel);
        let dst = dest_workdir.join(&rel);
        if !src.is_file() || dst.exists() {
            continue;
        }
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::copy(&src, &dst).is_ok() {
            copied.push(rel);
        }
    }
    copied
}

fn dir_explicitly_mentioned(rules_text: &str, dir_name: &str) -> bool {
    rules_text.lines().any(|l| {
        let t = l.trim();
        !t.is_empty() && !t.starts_with('#') && t.contains(dir_name)
    })
}

fn collect_worktreeinclude_candidates(
    root: &std::path::Path,
    dir: &std::path::Path,
    depth: usize,
    rules_text: &str,
    tracked_paths: &HashSet<String>,
    out: &mut Vec<String>,
) {
    const MAX_DEPTH: usize = 8;
    const MAX_FILES: usize = 10_000;
    const HEAVY_DIRS: [&str; 6] = ["node_modules", "target", ".venv", "venv", "dist", "build"];
    if depth > MAX_DEPTH || out.len() >= MAX_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_FILES {
            break;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".git" || name_str == ".worktreeinclude" {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if HEAVY_DIRS.contains(&name_str.as_ref())
                && !dir_explicitly_mentioned(rules_text, &name_str)
            {
                continue;
            }
            collect_worktreeinclude_candidates(
                root,
                &path,
                depth + 1,
                rules_text,
                tracked_paths,
                out,
            );
        } else if meta.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if !tracked_paths.contains(&rel_str) {
                out.push(rel_str);
            }
        }
    }
}

pub(super) fn append_lines(path: &PathBuf, lines: &[String]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let existing = std::fs::read(path).unwrap_or_default();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    if !existing.is_empty() && !existing.ends_with(b"\n") {
        f.write_all(b"\n")?;
    }
    let existing_text = String::from_utf8_lossy(&existing);
    let mut seen: HashSet<String> = existing_text
        .lines()
        .map(|e| e.trim().to_string())
        .collect();
    for l in lines {
        let trimmed = l.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_string()) {
            continue;
        }
        f.write_all(l.as_bytes())?;
        f.write_all(b"\n")?;
    }
    Ok(())
}
