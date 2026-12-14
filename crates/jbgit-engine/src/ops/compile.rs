use jbgit_core::{FixupKind, GitOp, MergeOptions, PullOptions, RebaseOptions, WorktreeBranch};

use super::*;

/// Compiles declarative [`GitOp`] variants into concrete `git` CLI steps.
/// Returns `None` for stateful/filesystem operations handled directly by [`Runner`].
pub(crate) fn compile_simple_steps(op: &GitOp) -> Option<Vec<CompiledStep>> {
    let no_edit = |step: CompiledStep| step.with_env("GIT_EDITOR", ":");
    let steps = match op {
        GitOp::Checkout { target, detach } => {
            let mut args = vec!["checkout".to_string()];
            if *detach {
                args.push("--detach".to_string());
            }
            args.push(target.clone());
            vec![CompiledStep::new(args)]
        }
        GitOp::ForceCheckout { target } => {
            vec![CompiledStep::new(["checkout", "-f", target.as_str()])]
        }
        GitOp::CheckoutNewBranch {
            name,
            start,
            track,
            force,
        } => {
            let mut args = vec![
                "checkout".to_string(),
                if *force { "-B" } else { "-b" }.to_string(),
                name.clone(),
            ];
            if *track {
                args.push("--track".to_string());
            }
            args.push(start.clone());
            vec![CompiledStep::new(args)]
        }
        GitOp::CheckoutResetBranch { name, start } => vec![CompiledStep::new([
            "checkout",
            "-B",
            name.as_str(),
            "--track",
            start.as_str(),
        ])],
        GitOp::CreateBranch {
            name,
            start,
            force,
            track,
        } => {
            let mut args = vec!["branch".to_string()];
            if *force {
                args.push("-f".to_string());
            }
            if *track {
                args.push("--track".to_string());
            }
            args.extend(["--".to_string(), name.clone(), start.clone()]);
            vec![CompiledStep::new(args)]
        }
        GitOp::RenameBranch { old, new } => {
            vec![CompiledStep::new([
                "branch",
                "-m",
                "--",
                old.as_str(),
                new.as_str(),
            ])]
        }
        GitOp::DeleteBranch { name, force, .. } => vec![CompiledStep::new([
            "branch",
            if *force { "-D" } else { "-d" },
            "--",
            name.as_str(),
        ])],
        GitOp::RestoreBranch { name, oid } => vec![CompiledStep::new(vec![
            "branch".to_string(),
            "--".to_string(),
            name.clone(),
            oid.to_string(),
        ])],
        GitOp::DeleteRemoteBranch { remote, branch } => vec![CompiledStep::new([
            "push",
            "--delete",
            "--",
            remote.as_str(),
            branch.as_str(),
        ])],
        GitOp::CreateTag {
            name,
            target,
            message,
            force,
            sign,
        } => {
            let mut args = vec!["tag".to_string()];
            if *force {
                args.push("-f".to_string());
            }
            if *sign {
                let msg = message
                    .as_deref()
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or(name.as_str());
                args.extend(["-s".to_string(), "-m".to_string(), msg.to_string()]);
            } else if let Some(m) = message.as_ref().filter(|m| !m.trim().is_empty()) {
                args.extend(["-a".to_string(), "-m".to_string(), m.clone()]);
            }
            args.extend(["--".to_string(), name.clone(), target.to_string()]);
            vec![CompiledStep::new(args)]
        }
        GitOp::DeleteTag { name, .. } => {
            vec![CompiledStep::new(["tag", "-d", "--", name.as_str()])]
        }
        GitOp::RestoreTag { name, oid } => vec![CompiledStep::new(vec![
            "tag".to_string(),
            "--".to_string(),
            name.clone(),
            oid.to_string(),
        ])],
        GitOp::DeleteRemoteTag { remote, name } => vec![CompiledStep::new([
            "push",
            "--delete",
            "--",
            remote.as_str(),
            &format!("refs/tags/{name}"),
        ])],
        GitOp::PushTag {
            remote,
            name,
            force,
        } => {
            let mut args = vec!["push".to_string()];
            if *force {
                args.push("--force".to_string());
            }
            args.push("--".to_string());
            args.push(remote.clone());
            args.push(format!("refs/tags/{name}:refs/tags/{name}"));
            vec![CompiledStep::new(args)]
        }
        GitOp::AddRemote { name, url } => vec![CompiledStep::new([
            "remote",
            "add",
            "--",
            name.as_str(),
            url.as_str(),
        ])],
        GitOp::RenameRemote { old, new } => vec![CompiledStep::new([
            "remote",
            "rename",
            "--",
            old.as_str(),
            new.as_str(),
        ])],
        GitOp::RemoveRemote { name } => {
            vec![CompiledStep::new(["remote", "remove", "--", name.as_str()])]
        }
        GitOp::SetRemoteUrl { name, url, push } => {
            let mut args = vec!["remote".to_string(), "set-url".to_string()];
            if *push {
                args.push("--push".to_string());
            }
            args.extend(["--".to_string(), name.clone(), url.clone()]);
            vec![CompiledStep::new(args)]
        }
        GitOp::FetchRemote { name } => {
            vec![CompiledStep::new(["fetch", "--prune", "--", name.as_str()])]
        }
        GitOp::AddWorktree {
            path,
            branch,
            force,
        } => {
            let path = path.to_string_lossy().into_owned();
            let mut args = vec!["worktree".to_string(), "add".to_string()];
            if *force {
                args.push("--force".to_string());
            }
            let tail = match branch {
                WorktreeBranch::Existing(name) => vec![path, name.clone()],
                WorktreeBranch::New { name, start } => {
                    args.extend(["-b".to_string(), name.clone()]);
                    vec![path, start.clone()]
                }
                WorktreeBranch::Detached(oid) => {
                    args.push("--detach".to_string());
                    vec![path, oid.to_string()]
                }
            };
            args.push("--".to_string());
            args.extend(tail);
            vec![CompiledStep::new(args)]
        }
        GitOp::RemoveWorktree { path, force } => {
            let mut args = vec!["worktree".to_string(), "remove".to_string()];
            if *force {
                args.push("--force".to_string());
            }
            args.extend(["--".to_string(), path.to_string_lossy().into_owned()]);
            vec![CompiledStep::new(args)]
        }
        GitOp::LockWorktree { path, reason } => {
            let mut args = vec!["worktree".to_string(), "lock".to_string()];
            if let Some(r) = reason.as_ref().filter(|r| !r.trim().is_empty()) {
                args.extend(["--reason".to_string(), r.trim().to_string()]);
            }
            args.extend(["--".to_string(), path.to_string_lossy().into_owned()]);
            vec![CompiledStep::new(args)]
        }
        GitOp::UnlockWorktree { path } => vec![CompiledStep::new(vec![
            "worktree".to_string(),
            "unlock".to_string(),
            "--".to_string(),
            path.to_string_lossy().into_owned(),
        ])],
        GitOp::PruneWorktrees => vec![CompiledStep::new(["worktree", "prune", "--verbose"])],
        GitOp::Merge { rev, options } => vec![compile_merge(rev, options)],
        GitOp::Rebase { options } => vec![compile_rebase(options)],
        GitOp::CherryPick {
            oids,
            no_commit,
            record_origin,
            mainline,
        } => {
            let mut args = vec!["cherry-pick".to_string()];
            if *no_commit {
                args.push("-n".to_string());
            }
            if *record_origin && !*no_commit {
                args.push("-x".to_string());
            }
            if let Some(parent) = mainline {
                args.push("-m".to_string());
                args.push(parent.to_string());
            }
            args.extend(oids.iter().map(ToString::to_string));
            vec![no_edit(CompiledStep::new(args))]
        }
        GitOp::Revert {
            oids,
            no_commit,
            mainline,
        } => {
            let mut args = vec!["revert".to_string()];
            if *no_commit {
                args.push("-n".to_string());
            } else {
                args.push("--no-edit".to_string());
            }
            if let Some(parent) = mainline {
                args.push("-m".to_string());
                args.push(parent.to_string());
            }
            args.extend(oids.iter().map(ToString::to_string));
            vec![no_edit(CompiledStep::new(args))]
        }
        GitOp::Reset { mode, target } => vec![CompiledStep::new(vec![
            "reset".to_string(),
            mode.flag().to_string(),
            target.to_string(),
        ])],
        GitOp::Fetch => vec![CompiledStep::new(["fetch", "--all", "--prune"])],
        GitOp::Pull { options } => vec![compile_pull(options)],
        GitOp::Push {
            branch,
            remote,
            remote_branch,
            set_upstream,
            force,
            tags,
            up_to,
            no_verify,
            expected_remote_oid,
        } => {
            let mut args = vec!["push".to_string(), "--porcelain".to_string()];
            let is_detached = branch == "HEAD";
            if *set_upstream && !is_detached {
                args.push("--set-upstream".to_string());
            }
            if *no_verify {
                args.push("--no-verify".to_string());
            }
            let target_branch = if remote_branch.is_empty() {
                branch.as_str()
            } else {
                remote_branch.as_str()
            };
            let dest_ref = if target_branch.starts_with("refs/") {
                target_branch.to_string()
            } else {
                format!("refs/heads/{target_branch}")
            };
            match force {
                jbgit_core::PushForce::WithLease => {
                    if let Some(oid) = expected_remote_oid {
                        args.push(format!("--force-with-lease={dest_ref}:{oid}"));
                    } else {
                        args.push("--force-with-lease".to_string());
                    }
                }
                jbgit_core::PushForce::Force => {
                    args.push("--force".to_string());
                }
                jbgit_core::PushForce::None => {}
            }
            if let Some(flag) = tags.flag() {
                args.push(flag.to_string());
            }
            args.push("--".to_string());
            args.push(remote.clone());
            match up_to {
                Some(oid) => args.push(format!("{oid}:{dest_ref}")),
                None if is_detached => args.push(format!("HEAD:{dest_ref}")),
                None => args.push(format!("refs/heads/{branch}:{dest_ref}")),
            }
            vec![CompiledStep::new(args)]
        }
        GitOp::SetIdentity {
            name,
            email,
            global,
        } => {
            let mut name_args = vec!["config".to_string()];
            let mut email_args = vec!["config".to_string()];
            if *global {
                name_args.push("--global".to_string());
                email_args.push("--global".to_string());
            }
            name_args.push("--".to_string());
            name_args.push("user.name".to_string());
            name_args.push(name.clone());
            email_args.push("--".to_string());
            email_args.push("user.email".to_string());
            email_args.push(email.clone());
            vec![CompiledStep::new(name_args), CompiledStep::new(email_args)]
        }
        GitOp::SetUpstream { branch, upstream } => vec![CompiledStep::new(vec![
            "branch".to_string(),
            format!("--set-upstream-to={upstream}"),
            "--".to_string(),
            branch.clone(),
        ])],
        GitOp::UnsetUpstream { branch } => vec![CompiledStep::new(vec![
            "branch".to_string(),
            "--unset-upstream".to_string(),
            "--".to_string(),
            branch.clone(),
        ])],
        GitOp::UpdateBranch {
            branch,
            remote,
            remote_branch,
        } => vec![CompiledStep::new(vec![
            "fetch".to_string(),
            "--".to_string(),
            remote.clone(),
            format!("refs/heads/{remote_branch}:refs/heads/{branch}"),
        ])],
        GitOp::RewordHead { message, no_verify } => {
            let mut args = vec![
                "commit".to_string(),
                "--amend".to_string(),
                "--only".to_string(),
                "--allow-empty".to_string(),
            ];
            if *no_verify {
                args.push("--no-verify".to_string());
            }
            args.extend(["-F".to_string(), "-".to_string()]);
            vec![CompiledStep::new(args).with_stdin(message.as_bytes().to_vec())]
        }
        GitOp::FixupCommit {
            target,
            kind,
            base,
            autosquash,
        } => {
            let mut commit_args = vec!["commit".to_string()];
            if *kind == FixupKind::Squash {
                commit_args.push("--no-edit".to_string());
            }
            commit_args.push(format!("{}{target}", kind.flag_prefix()));
            let mut steps = vec![no_edit(CompiledStep::new(commit_args))];
            if *autosquash {
                let onto = base.map_or_else(|| "--root".to_string(), |b| b.to_string());
                steps.push(
                    CompiledStep::new(vec![
                        "rebase".to_string(),
                        "-i".to_string(),
                        "--autosquash".to_string(),
                        "--autostash".to_string(),
                        onto,
                    ])
                    .with_env("GIT_SEQUENCE_EDITOR", ":")
                    .with_env("GIT_EDITOR", ":"),
                );
            }
            steps
        }
        GitOp::Ongoing { kind, step } => {
            vec![no_edit(CompiledStep::new([kind.command(), step.flag()]))]
        }
        GitOp::StashPush {
            message,
            include_untracked,
            keep_index,
            paths,
        } => {
            let mut args = vec!["stash".to_string(), "push".to_string()];
            if *include_untracked {
                args.push("--include-untracked".to_string());
            }
            if *keep_index {
                args.push("--keep-index".to_string());
            }
            if let Some(m) = message.as_ref().filter(|m| !m.trim().is_empty()) {
                args.extend(["-m".to_string(), m.clone()]);
            }
            if paths.is_empty() {
                vec![CompiledStep::new(args)]
            } else {
                vec![CompiledStep::with_pathspecs(args, paths)]
            }
        }
        GitOp::StashApply {
            index,
            pop,
            reinstate_index,
        } => {
            let mut args = vec![
                "stash".to_string(),
                if *pop { "pop" } else { "apply" }.to_string(),
            ];
            if *reinstate_index {
                args.push("--index".to_string());
            }
            args.push(format!("stash@{{{index}}}"));
            vec![CompiledStep::new(args)]
        }
        GitOp::StashDrop { index } => vec![CompiledStep::new(vec![
            "stash".to_string(),
            "drop".to_string(),
            format!("stash@{{{index}}}"),
        ])],
        GitOp::StashClear => vec![CompiledStep::new(["stash", "clear"])],
        GitOp::StashBranch { index, name } => vec![CompiledStep::new(vec![
            "stash".to_string(),
            "branch".to_string(),
            "--".to_string(),
            name.clone(),
            format!("stash@{{{index}}}"),
        ])],
        GitOp::IntentToAdd { paths } => {
            if paths.is_empty() {
                Vec::new()
            } else {
                vec![CompiledStep::with_pathspecs(
                    vec!["add".to_string(), "-N".to_string()],
                    paths,
                )]
            }
        }
        GitOp::CheckoutPaths { rev, paths } => {
            if paths.is_empty() {
                Vec::new()
            } else {
                vec![CompiledStep::with_pathspecs(
                    vec!["checkout".to_string(), rev.clone()],
                    paths,
                )]
            }
        }
        GitOp::RestorePaths {
            rev,
            paths,
            staged,
            worktree,
        } => {
            if paths.is_empty() {
                Vec::new()
            } else {
                let mut args = vec!["restore".to_string(), format!("--source={rev}")];
                if *staged {
                    args.push("--staged".to_string());
                }
                if *worktree || !*staged {
                    args.push("--worktree".to_string());
                }
                vec![CompiledStep::with_pathspecs(args, paths)]
            }
        }
        GitOp::SubmoduleUpdate { path } => {
            let mut args = vec![
                "submodule".to_string(),
                "update".to_string(),
                "--init".to_string(),
                "--recursive".to_string(),
            ];
            if let Some(p) = path {
                args.push("--".to_string());
                args.push(p.clone());
            }
            vec![CompiledStep::new(args)]
        }
        GitOp::Unshallow { remote } => vec![CompiledStep::new([
            "fetch",
            "--unshallow",
            "--progress",
            "--",
            remote.as_str(),
        ])],
        GitOp::BisectStart { bad, good } => {
            let mut args = vec!["bisect".to_string(), "start".to_string()];
            if let Some(b) = bad.as_deref().filter(|s| !s.trim().is_empty()) {
                args.push(b.to_string());
                args.extend(good.iter().cloned());
            } else if !good.is_empty() {
                args.push("HEAD".to_string());
                args.extend(good.iter().cloned());
            }
            vec![CompiledStep::new(args)]
        }
        GitOp::BisectMark { good, rev } => {
            let mut args = vec![
                "bisect".to_string(),
                if *good { "good" } else { "bad" }.to_string(),
            ];
            if let Some(r) = rev.as_deref().filter(|s| !s.trim().is_empty()) {
                args.push(r.to_string());
            }
            vec![CompiledStep::new(args)]
        }
        GitOp::BisectSkip => vec![CompiledStep::new(["bisect", "skip"])],
        GitOp::BisectReset => vec![CompiledStep::new(["bisect", "reset"])],
        GitOp::AcceptSide { .. }
        | GitOp::UnresolveConflict { .. }
        | GitOp::RewriteHistory { .. }
        | GitOp::ApplyPatch { .. }
        | GitOp::CreatePatchFile { .. }
        | GitOp::PatchToClipboard { .. }
        | GitOp::AddToIgnore { .. }
        | GitOp::DeleteFiles { .. }
        | GitOp::Sequence(_)
        | GitOp::UpdateProject { .. }
        | GitOp::CherryPickAllowEmpty
        | GitOp::Smart(_) => return None,
    };
    Some(steps)
}

/// Keeps a commit-message file Git prepared for the next commit, minus comment lines
/// matching the repository's `core.commentChar`.
#[cfg(test)]
pub(crate) fn clean_prepared_message(raw: &str) -> Option<String> {
    clean_prepared_message_with_char(raw, '#')
}

pub(crate) fn clean_prepared_message_with_char(raw: &str, comment_char: char) -> Option<String> {
    let cleaned = jbgit_core::strip_commit_comments(raw, comment_char);
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn compile_merge(rev: &str, options: &MergeOptions) -> CompiledStep {
    if *options == MergeOptions::default() {
        return CompiledStep::new(["merge", "--no-edit", "--", rev]).with_env("GIT_EDITOR", ":");
    }
    let mut args = vec!["merge".to_string()];
    if let Some(flag) = options.ff.flag() {
        args.push(flag.to_string());
    }
    if options.squash {
        args.push("--squash".to_string());
    }
    if options.no_commit {
        args.push("--no-commit".to_string());
    }
    if let Some(s) = options.strategy.as_deref().filter(|s| !s.trim().is_empty()) {
        args.extend(["-s".to_string(), s.trim().to_string()]);
    }
    if let Some(x) = options
        .strategy_option
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        args.extend(["-X".to_string(), x.trim().to_string()]);
    }
    if options.allow_unrelated {
        args.push("--allow-unrelated-histories".to_string());
    }
    // `git merge -F -` does not read stdin, so the (possibly multi-line) message
    // travels as one `-m` argument; no shell is involved, so newlines are preserved.
    match options.effective_message() {
        Some(m) => args.extend(["-m".to_string(), m.to_string()]),
        None => args.push("--no-edit".to_string()),
    }
    args.push("--".to_string());
    args.push(rev.to_string());
    CompiledStep::new(args).with_env("GIT_EDITOR", ":")
}

fn compile_pull(options: &PullOptions) -> CompiledStep {
    if *options == PullOptions::default() {
        return CompiledStep::new(["pull", "--no-edit"]).with_env("GIT_EDITOR", ":");
    }
    let mut args = vec!["pull".to_string()];
    if options.rebase {
        args.push("--rebase".to_string());
    } else {
        if let Some(flag) = options.ff.flag() {
            args.push(flag.to_string());
        }
        if options.squash {
            args.push("--squash".to_string());
        }
        if options.no_commit {
            args.push("--no-commit".to_string());
        }
        if !options.squash && !options.no_commit {
            args.push("--no-edit".to_string());
        }
    }
    if options.no_verify {
        args.push("--no-verify".to_string());
    }
    if let Some(remote) = options.effective_remote() {
        args.push("--".to_string());
        args.push(remote.to_string());
        if let Some(branch) = options.effective_branch() {
            args.push(branch.to_string());
        }
    }
    CompiledStep::new(args).with_env("GIT_EDITOR", ":")
}

fn compile_rebase(options: &RebaseOptions) -> CompiledStep {
    let mut args = vec!["rebase".to_string()];
    let use_interactive = options.interactive || options.autosquash;
    if use_interactive {
        args.push("-i".to_string());
    }
    if options.rebase_merges {
        args.push("--rebase-merges".to_string());
    }
    if options.update_refs {
        args.push("--update-refs".to_string());
    }
    if options.keep_empty {
        args.push("--keep-empty".to_string());
    }
    if options.autosquash {
        args.push("--autosquash".to_string());
    }
    if options.root {
        if let Some(onto) = options.effective_onto() {
            args.push("--onto".to_string());
            args.push(onto.to_string());
        }
        args.push("--root".to_string());
        if let Some(branch) = options.effective_branch() {
            args.push("--".to_string());
            args.push(branch.to_string());
        }
    } else {
        let mut positional = Vec::new();
        if let Some(upstream) = options.effective_upstream() {
            if let Some(onto) = options.effective_onto() {
                args.push("--onto".to_string());
                args.push(onto.to_string());
            }
            positional.push(upstream.to_string());
        } else if let Some(onto) = options.effective_onto() {
            positional.push(onto.to_string());
        }
        if let Some(branch) = options.effective_branch() {
            positional.push(branch.to_string());
        }
        if !positional.is_empty() {
            args.push("--".to_string());
            args.extend(positional);
        }
    }
    let step = CompiledStep::new(args).with_env("GIT_EDITOR", ":");
    if use_interactive {
        step.with_env("GIT_SEQUENCE_EDITOR", ":")
    } else {
        step
    }
}
