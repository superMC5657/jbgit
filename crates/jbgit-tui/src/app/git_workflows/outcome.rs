use jbgit_core::{
    FastForward, GitFailure, GitOp, GitOpOutcome, MergeOptions, Oid, OngoingKind, OngoingStep,
    PushForce, RebaseOptions, WorkspaceTab, is_protected_branch, matches_protected_branch_patterns,
    parse_push_porcelain,
};

use crate::app::{Action, AppState, Effect, ModalLayer, Notification};
use crate::dialogs::{ChoiceDialog, ChoiceOption, Dialog};

impl AppState {
    /// Reacts to a finished [`GitOp`]: notices, Smart Operation dialog,
    /// merged-branch cleanup, `[Restore Branch]`, clipboard patches.
    pub(crate) fn apply_git_outcome(&mut self, outcome: GitOpOutcome, effects: &mut Vec<Effect>) {
        let op = match &outcome.op {
            GitOp::Smart(inner) => inner.as_ref().clone(),
            other => other.clone(),
        };
        if matches!(op, GitOp::Fetch | GitOp::FetchRemote { .. }) {
            for layer in &mut self.modal_stack {
                if let ModalLayer::Dialog(d) = layer
                    && let Dialog::Pull(p) = d.as_mut()
                {
                    p.fetching = false;
                }
            }
        }
        let is_smart = matches!(outcome.op, GitOp::Smart(_));
        let op_label = self.i18n.git_op_label(&outcome.op);
        if outcome.success {
            self.status_notice = Some(self.i18n.t_fmt("toast.op_done", &[("label", &op_label)]));
            match &op {
                GitOp::DeleteBranch { name, tip, .. } => {
                    let short_s = tip.short();
                    self.notification = Some(Notification {
                        text: self.i18n.t_fmt(
                            "toast.deleted_branch",
                            &[("name", name), ("short", &short_s)],
                        ),
                        is_error: false,
                        action: Some((
                            self.i18n.t("toast.restore_branch_btn").into(),
                            vec![Action::RunGitOp(GitOp::RestoreBranch {
                                name: name.clone(),
                                oid: *tip,
                            })],
                        )),
                    });
                }
                GitOp::DeleteTag { name, tip } => {
                    self.notify_deleted_tag(name, *tip);
                }
                GitOp::Sequence(ops) => {
                    self.pending_batch_branch_deletes.clear();
                    if !ops.is_empty()
                        && ops.iter().all(|o| matches!(o, GitOp::DeleteBranch { .. }))
                    {
                        let restore_ops: Vec<GitOp> = ops
                            .iter()
                            .filter_map(|o| match o {
                                GitOp::DeleteBranch { name, tip, .. } => {
                                    Some(GitOp::RestoreBranch {
                                        name: name.clone(),
                                        oid: *tip,
                                    })
                                }
                                _ => None,
                            })
                            .collect();
                        let count_s = restore_ops.len().to_string();
                        self.notification = Some(Notification {
                            text: self
                                .i18n
                                .t_fmt("toast.deleted_branches_batch", &[("count", &count_s)]),
                            is_error: false,
                            action: Some((
                                self.i18n.t_fmt(
                                    "toast.restore_branches_batch_btn",
                                    &[("count", &count_s)],
                                ),
                                vec![Action::RunGitOp(GitOp::Sequence(restore_ops))],
                            )),
                        });
                    }
                    if let Some(GitOp::DeleteTag { name, tip }) = ops.first() {
                        self.notify_deleted_tag(name, *tip);
                    }
                    if let Some(GitOp::Push {
                        branch,
                        remote,
                        remote_branch,
                        ..
                    }) = ops.last()
                    {
                        self.notify_push_summary(branch, remote, remote_branch, &outcome.stdout);
                    }
                }
                GitOp::Push {
                    branch,
                    remote,
                    remote_branch,
                    ..
                } => {
                    self.notify_push_summary(branch, remote, remote_branch, &outcome.stdout);
                }
                GitOp::Pull { options }
                    if options.leaves_changes_uncommitted()
                        && outcome.prepared_message.is_some() =>
                {
                    self.apply_uncommitted_merge_or_pull(
                        outcome.prepared_message.as_deref(),
                        options.squash,
                        effects,
                    );
                }
                GitOp::Merge { options, .. }
                    if options.leaves_changes_uncommitted()
                        && outcome.prepared_message.is_some() =>
                {
                    self.apply_uncommitted_merge_or_pull(
                        outcome.prepared_message.as_deref(),
                        options.squash,
                        effects,
                    );
                }
                GitOp::Merge { rev, options } if !options.leaves_changes_uncommitted() => {
                    let snap = self.snapshot();
                    let current = snap.and_then(|s| s.head_branch.clone());
                    let source = snap.and_then(|s| s.local_branch(rev)).map(|r| r.target_oid);
                    if let Some(tip) = source
                        && !is_protected_branch(rev)
                        && current.as_deref() != Some(rev.as_str())
                    {
                        let cur = current.unwrap_or_else(|| "HEAD".into());
                        let i18n = self.i18n.clone();
                        self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
                            i18n.t("dialog.merge_cleanup.title"),
                            vec![
                                i18n.t_fmt(
                                    "dialog.merge_cleanup.merged_into",
                                    &[("rev", rev), ("cur", &cur)],
                                ),
                                i18n.t_fmt("dialog.merge_cleanup.ask_delete", &[("rev", rev)]),
                            ],
                            vec![
                                ChoiceOption::new(
                                    i18n.t_fmt("dialog.merge_cleanup.delete_btn", &[("rev", rev)]),
                                    Some('d'),
                                    vec![Action::RunGitOp(GitOp::DeleteBranch {
                                        name: rev.clone(),
                                        force: false,
                                        tip,
                                    })],
                                ),
                                ChoiceOption::new(
                                    i18n.t("dialog.merge_cleanup.keep_btn"),
                                    Some('k'),
                                    Vec::new(),
                                ),
                            ],
                        )));
                    }
                }
                GitOp::AcceptSide { paths, .. } => {
                    let prompt_done = if let Some(cq) = self.modal_stack.conflict_queue_mut() {
                        for p in paths {
                            if let Some(entry) = cq.entries.iter_mut().find(|e| &e.path == p) {
                                entry.resolved = true;
                            }
                            cq.multi_selected.remove(p);
                        }
                        if cq.all_resolved() && !cq.completion_prompted {
                            cq.completion_prompted = true;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if prompt_done {
                        self.open_all_conflicts_resolved_dialog();
                    }
                }
                GitOp::UnresolveConflict { paths } => {
                    if let Some(cq) = self.modal_stack.conflict_queue_mut() {
                        for p in paths {
                            if let Some(entry) = cq.entries.iter_mut().find(|e| &e.path == p) {
                                entry.resolved = false;
                            }
                            cq.multi_selected.remove(p);
                        }
                        cq.completion_prompted = false;
                    }
                }
                GitOp::PatchToClipboard { .. } => {
                    let mut text = outcome.stdout.join("\n");
                    text.push('\n');
                    let count_s = outcome.stdout.len().to_string();
                    self.status_notice = Some(
                        self.i18n
                            .t_fmt("toast.copied_patch", &[("count", &count_s)]),
                    );
                    effects.push(Effect::CopyToClipboard(text));
                }
                GitOp::CreatePatchFile { .. } => {
                    let count_s = outcome.stdout.len().to_string();
                    self.status_notice = Some(
                        self.i18n
                            .t_fmt("toast.created_patches", &[("count", &count_s)]),
                    );
                }
                GitOp::RewordHead { .. } | GitOp::RewriteHistory { .. } => {
                    self.log.graph.clear_multi_selection();
                    if outcome.paused_for_edit {
                        self.handle_rebase_paused_for_edit(effects);
                    }
                }
                GitOp::UpdateProject { .. } => {
                    self.notify_update_info(outcome.update_info.as_ref());
                }
                GitOp::SetIdentity { name, email, .. } => {
                    self.stage_workbench
                        .set_identity_in_precheck(name.clone(), email.clone());
                    effects.push(Effect::RequestCommitPrecheck);
                    self.status_notice = Some(self.i18n.t("toast.identity_saved").to_string());
                    if let Some(pending) = self.pending_commit_after_identity.take() {
                        effects.extend(self.dispatch(Action::ExecuteCommitConfirmed(pending)));
                    }
                }
                GitOp::AddRemote { name, .. } => {
                    self.status_notice =
                        Some(self.i18n.t_fmt("toast.remote_added", &[("name", name)]));
                    self.select_remote_in_modal(name);
                }
                GitOp::RenameRemote { new, .. } => self.select_remote_in_modal(new),
                GitOp::AddWorktree { .. }
                | GitOp::RemoveWorktree { .. }
                | GitOp::PruneWorktrees => self.on_worktree_op_succeeded(&op),
                GitOp::SubmoduleUpdate { path } => {
                    self.status_notice = Some(match path {
                        Some(p) => self
                            .i18n
                            .t_fmt("toast.submodule_updated_one", &[("path", p)]),
                        None => self.i18n.t("toast.submodules_updated").to_string(),
                    });
                }
                GitOp::Unshallow { remote } => {
                    self.invalidate_shallow_caches(effects);
                    self.status_notice = Some(
                        self.i18n
                            .t_fmt("toast.unshallow_done", &[("remote", remote)]),
                    );
                }
                GitOp::BisectStart { .. } | GitOp::BisectMark { .. } => {
                    if let Some(culprit_line) = outcome
                        .stdout
                        .iter()
                        .find(|l| l.contains("is the first bad commit"))
                    {
                        self.status_notice = Some(culprit_line.trim().to_string());
                    }
                }
                GitOp::Ongoing {
                    step: OngoingStep::Continue | OngoingStep::Abort | OngoingStep::Skip,
                    ..
                } => {
                    if outcome.paused_for_edit {
                        self.handle_rebase_paused_for_edit(effects);
                    } else {
                        let now = self.now();
                        self.stage_workbench.clear_stale_prepared_message(now);
                        self.pending_update_stash_restore = true;
                        self.restore_pending_update_stash(false, effects);
                    }
                }
                _ => {}
            }
            if outcome.stash_kept {
                self.notification = Some(Notification {
                    text: self.i18n.t("toast.stash_kept").into(),
                    is_error: true,
                    action: Some((
                        self.i18n.t("toast.unstash_btn").into(),
                        vec![Action::RunGitOp(GitOp::StashApply {
                            index: 0,
                            pop: true,
                            reinstate_index: false,
                        })],
                    )),
                });
            }
            return;
        }

        let label = op_label;
        if matches!(op, GitOp::SetIdentity { .. }) {
            self.pending_commit_after_identity = None;
        }
        if let Some(f) = &outcome.failure
            && self.on_worktree_failure(&op, f)
        {
            return;
        }
        let i18n = self.i18n.clone();
        match outcome.failure.clone() {
            Some(
                GitFailure::LocalChangesOverwritten { files }
                | GitFailure::UntrackedOverwritten { files },
            ) if op.supports_smart() && !is_smart => {
                let verb_key = match &op {
                    GitOp::Merge { .. } => "dialog.smart.verb.merge",
                    GitOp::Rebase { .. } => "dialog.smart.verb.rebase",
                    GitOp::Pull { options } if options.rebase => "dialog.smart.verb.rebase",
                    GitOp::Pull { .. } => "dialog.smart.verb.pull",
                    GitOp::CherryPick { .. } => "dialog.smart.verb.cherry_pick",
                    GitOp::Revert { .. } => "dialog.smart.verb.revert",
                    GitOp::Reset { .. } => "dialog.smart.verb.reset",
                    _ => "dialog.smart.verb.checkout",
                };
                let verb = i18n.t(verb_key);
                let mut body = if files.is_empty() {
                    vec![i18n.t_fmt(
                        "dialog.smart.overwrite_prompt_generic",
                        &[("label", &label)],
                    )]
                } else {
                    let count_s = files.len().to_string();
                    let mut lines = vec![i18n.t_fmt(
                        "dialog.smart.overwrite_prompt",
                        &[("label", &label), ("count", &count_s)],
                    )];
                    lines.extend(files.iter().take(6).map(|f| format!("  • {f}")));
                    if files.len() > 6 {
                        let rem_s = (files.len() - 6).to_string();
                        lines.push(i18n.t_fmt("dialog.smart.more_files", &[("count", &rem_s)]));
                    }
                    lines.push(String::new());
                    lines
                };
                body.push(i18n.t_fmt("dialog.smart.explain", &[("verb", verb)]));
                let mut options = vec![ChoiceOption::new(
                    i18n.t_fmt("dialog.smart.title", &[("verb", verb)]),
                    Some('s'),
                    vec![Action::RunGitOp(GitOp::Smart(Box::new(op.clone())))],
                )];
                let force_target = match &op {
                    GitOp::Checkout { target, .. } => Some(target.clone()),
                    _ => None,
                };
                if let Some(target) = force_target {
                    options.push(
                        ChoiceOption::new(
                            i18n.t("dialog.smart.force_checkout"),
                            Some('f'),
                            vec![Action::RunGitOp(GitOp::ForceCheckout { target })],
                        )
                        .danger(),
                    );
                }
                options.push(ChoiceOption::new(i18n.cancel(), Some('c'), Vec::new()));
                self.status_notice =
                    Some(i18n.t_fmt("toast.overwritten_notice", &[("label", &label)]));
                self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
                    i18n.t_fmt("dialog.smart.title", &[("verb", verb)]),
                    body,
                    options,
                )));
            }
            Some(GitFailure::Conflicts) => {
                let is_update = matches!(op, GitOp::UpdateProject { .. });
                if is_update && outcome.stash_kept && outcome.update_info.is_none() {
                    self.pending_update_stash = true;
                    self.pending_update_stash_restore = false;
                }
                let kept = if is_update && outcome.stash_kept {
                    if outcome.update_info.is_some() {
                        i18n.t("toast.update_stash_pop_conflict")
                    } else {
                        i18n.t("toast.update_stash_kept")
                    }
                } else if outcome.stash_kept {
                    i18n.t("toast.local_changes_kept")
                } else {
                    ""
                };
                self.set_error_notice(i18n.t_fmt(
                    "toast.stopped_on_conflicts",
                    &[("label", &label), ("kept", kept)],
                ));
            }
            Some(GitFailure::EmptyCherryPick) => {
                self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
                    i18n.t("dialog.empty_cherry_pick.title"),
                    vec![i18n.t("dialog.empty_cherry_pick.body").to_string()],
                    vec![
                        ChoiceOption::new(
                            i18n.t("dialog.empty_cherry_pick.skip_btn"),
                            Some('s'),
                            vec![Action::RunGitOp(GitOp::Ongoing {
                                kind: OngoingKind::CherryPick,
                                step: OngoingStep::Skip,
                            })],
                        ),
                        ChoiceOption::new(
                            i18n.t("dialog.empty_cherry_pick.allow_empty_btn"),
                            Some('e'),
                            vec![Action::RunGitOp(GitOp::CherryPickAllowEmpty)],
                        ),
                        ChoiceOption::new(
                            i18n.t("dialog.empty_cherry_pick.abort_btn"),
                            Some('a'),
                            vec![Action::RunGitOp(GitOp::Ongoing {
                                kind: OngoingKind::CherryPick,
                                step: OngoingStep::Abort,
                            })],
                        ),
                    ],
                )));
            }
            Some(GitFailure::NotFullyMerged) => {
                if let GitOp::DeleteBranch { name, tip, .. } = &op {
                    let mut body = vec![
                        i18n.t_fmt("dialog.confirm_delete.not_merged_prompt", &[("name", name)]),
                    ];
                    if let Some(snap) = self.snapshot()
                        && let Some(head) = snap.head_oid
                    {
                        const PREVIEW_LIMIT: usize = 8;
                        let total = snap.count_exclusive(*tip, head);
                        let commits = snap.exclusive_commits(*tip, head, PREVIEW_LIMIT);
                        for c in &commits {
                            body.push(format!("  • {} {}", c.oid.short(), c.subject));
                        }
                        if total > commits.len() && !commits.is_empty() {
                            let more = (total - commits.len()).to_string();
                            body.push(
                                i18n.t_fmt("dialog.confirm_delete.and_more", &[("count", &more)]),
                            );
                        }
                    }
                    body.push(i18n.t("dialog.confirm_delete.not_merged_warn").into());
                    self.push_dialog(Dialog::Choice(ChoiceDialog::confirm(
                        i18n.t("dialog.confirm_delete.title_unmerged"),
                        body,
                        i18n.t("dialog.confirm_delete.force_delete_btn"),
                        i18n.cancel(),
                        vec![Action::RunGitOp(GitOp::DeleteBranch {
                            name: name.clone(),
                            force: true,
                            tip: *tip,
                        })],
                    )));
                }
            }
            Some(GitFailure::TagAlreadyExists) => match &op {
                GitOp::CreateTag {
                    name,
                    target,
                    message,
                    force: false,
                    sign,
                } => {
                    self.push_dialog(Dialog::Choice(ChoiceDialog::confirm(
                        i18n.t("dialog.tag_exists.title"),
                        vec![i18n.t_fmt("dialog.tag_exists.local_body", &[("name", name)])],
                        i18n.t("dialog.tag_exists.overwrite_btn"),
                        i18n.cancel(),
                        vec![Action::RunGitOp(GitOp::CreateTag {
                            name: name.clone(),
                            target: *target,
                            message: message.clone(),
                            force: true,
                            sign: *sign,
                        })],
                    )));
                }
                GitOp::PushTag {
                    remote,
                    name,
                    force: false,
                } => {
                    self.push_dialog(Dialog::Choice(ChoiceDialog::confirm(
                        i18n.t("dialog.tag_exists.title"),
                        vec![i18n.t_fmt(
                            "dialog.tag_exists.remote_body",
                            &[("name", name), ("remote", remote)],
                        )],
                        i18n.t("dialog.tag_exists.force_push_btn"),
                        i18n.cancel(),
                        vec![Action::RunGitOp(GitOp::PushTag {
                            remote: remote.clone(),
                            name: name.clone(),
                            force: true,
                        })],
                    )));
                }
                _ => {
                    self.set_error_notice(i18n.t_fmt("toast.op_failed", &[("label", &label)]));
                }
            },
            Some(GitFailure::PushRejected) => {
                if let GitOp::Push {
                    branch,
                    remote,
                    remote_branch,
                    set_upstream,
                    force,
                    tags,
                    up_to,
                    no_verify,
                    expected_remote_oid,
                } = &op
                {
                    let target_branch = if remote_branch.is_empty() {
                        branch.as_str()
                    } else {
                        remote_branch.as_str()
                    };
                    let target_ref = format!("{remote}/{target_branch}");
                    let is_current = self
                        .snapshot()
                        .and_then(|s| s.head_branch.as_deref())
                        .is_none_or(|cur| cur == branch);
                    let is_protected = matches_protected_branch_patterns(
                        target_branch,
                        &self.config.jbgit.push.protected_branches,
                    );
                    let branch_tip = self
                        .snapshot()
                        .and_then(|s| s.local_branch(branch).map(|b| b.target_oid).or(s.head_oid));
                    let remote_tip = self
                        .snapshot()
                        .and_then(|s| s.remote_branch(remote, target_branch))
                        .map(|r| r.target_oid);
                    let rebase_has_merges = match (self.snapshot(), remote_tip, branch_tip) {
                        (Some(snap), Some(base), Some(tip)) => {
                            snap.has_merge_commits_in_range(base, tip)
                        }
                        _ => false,
                    };
                    let partial_up_to = up_to.filter(|oid| branch_tip != Some(*oid));
                    let smart_merge = GitOp::Smart(Box::new(GitOp::Sequence(vec![
                        GitOp::Fetch,
                        GitOp::Merge {
                            rev: target_ref.clone(),
                            options: MergeOptions::default(),
                        },
                    ])));
                    let smart_rebase = GitOp::Smart(Box::new(GitOp::Sequence(vec![
                        GitOp::Fetch,
                        GitOp::Rebase {
                            options: RebaseOptions::onto(
                                target_ref.clone(),
                                (!is_current).then(|| branch.clone()),
                            ),
                        },
                    ])));
                    let mut options = Vec::new();
                    if partial_up_to.is_some() {
                        if is_current {
                            options.push(ChoiceOption::new(
                                i18n.t("dialog.push.merge_only_btn"),
                                Some('m'),
                                vec![Action::RunGitOp(smart_merge)],
                            ));
                        }
                        let mut rebase_opt = ChoiceOption::new(
                            i18n.t("dialog.push.rebase_only_btn"),
                            Some('r'),
                            vec![Action::RunGitOp(smart_rebase)],
                        );
                        if rebase_has_merges {
                            rebase_opt = rebase_opt.danger();
                        }
                        options.push(rebase_opt);
                    } else {
                        let retry_push = GitOp::Push {
                            branch: branch.clone(),
                            remote: remote.clone(),
                            remote_branch: target_branch.to_string(),
                            set_upstream: *set_upstream,
                            force: *force,
                            tags: *tags,
                            up_to: None,
                            no_verify: *no_verify,
                            expected_remote_oid: None,
                        };
                        if is_current {
                            options.push(ChoiceOption::new(
                                i18n.t("dialog.push.merge_retry_btn"),
                                Some('m'),
                                vec![Action::RunGitOp(GitOp::Sequence(vec![
                                    smart_merge,
                                    retry_push.clone(),
                                ]))],
                            ));
                        }
                        let mut rebase_opt = ChoiceOption::new(
                            i18n.t("dialog.push.rebase_retry_btn"),
                            Some('r'),
                            vec![Action::RunGitOp(GitOp::Sequence(vec![
                                smart_rebase,
                                retry_push,
                            ]))],
                        );
                        if rebase_has_merges {
                            rebase_opt = rebase_opt.danger();
                        }
                        options.push(rebase_opt);
                    }
                    if !force.is_force() && !is_protected {
                        options.push(
                            ChoiceOption::new(
                                i18n.t("dialog.push.force_push_btn"),
                                Some('f'),
                                vec![Action::RunGitOp(GitOp::Push {
                                    branch: branch.clone(),
                                    remote: remote.clone(),
                                    remote_branch: target_branch.to_string(),
                                    set_upstream: *set_upstream,
                                    force: PushForce::WithLease,
                                    tags: *tags,
                                    up_to: *up_to,
                                    no_verify: *no_verify,
                                    expected_remote_oid: *expected_remote_oid,
                                })],
                            )
                            .danger(),
                        );
                    }
                    options.push(ChoiceOption::new(i18n.cancel(), Some('c'), Vec::new()));
                    let mut body = vec![i18n.t_fmt(
                        "dialog.push.rejected_body",
                        &[("remote", remote), ("branch", target_branch)],
                    )];
                    if rebase_has_merges {
                        body.push(i18n.t("dialog.push.rebase_merge_warning").to_string());
                    }
                    if let Some(oid) = partial_up_to {
                        body.push(
                            i18n.t_fmt("dialog.push.rejected_up_to_note", &[("oid", &oid.short())]),
                        );
                    } else if is_protected {
                        body.push(i18n.t_fmt(
                            "dialog.push_full.protected_force_blocked",
                            &[("branch", target_branch)],
                        ));
                    } else {
                        body.push(i18n.t("dialog.push.rejected_hint").into());
                    }
                    self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
                        i18n.t("dialog.push.rejected_title"),
                        body,
                        options,
                    )));
                } else {
                    self.set_error_notice(
                        i18n.t_fmt("toast.push_rejected_notice", &[("label", &label)]),
                    );
                }
            }
            Some(GitFailure::NotFastForward) => match &op {
                GitOp::Merge { rev, options } if options.ff == FastForward::FfOnly => {
                    let cur = self
                        .snapshot()
                        .and_then(|s| s.head_branch.clone())
                        .unwrap_or_else(|| "HEAD".to_string());
                    let merge_anyway = GitOp::Merge {
                        rev: rev.clone(),
                        options: MergeOptions {
                            ff: FastForward::Default,
                            ..options.clone()
                        },
                    };
                    self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
                        i18n.t("dialog.not_ff.title"),
                        vec![
                            i18n.t_fmt("dialog.not_ff.body", &[("rev", rev), ("cur", &cur)]),
                            i18n.t("dialog.not_ff.hint").to_string(),
                        ],
                        vec![
                            ChoiceOption::new(
                                i18n.t("dialog.not_ff.merge_btn"),
                                Some('m'),
                                vec![Action::RunGitOp(merge_anyway)],
                            ),
                            ChoiceOption::new(
                                i18n.t_fmt("dialog.not_ff.rebase_btn", &[("rev", rev)]),
                                Some('r'),
                                vec![Action::RunGitOp(GitOp::Rebase {
                                    options: RebaseOptions::onto(rev.clone(), None),
                                })],
                            ),
                            ChoiceOption::new(i18n.cancel(), Some('c'), Vec::new()),
                        ],
                    )));
                }
                _ => self
                    .set_error_notice(i18n.t_fmt("toast.not_fast_forward", &[("label", &label)])),
            },
            Some(
                GitFailure::LocalChangesOverwritten { .. }
                | GitFailure::UntrackedOverwritten { .. },
            ) => {
                self.set_error_notice(i18n.t_fmt("toast.overwritten_notice", &[("label", &label)]));
            }
            Some(GitFailure::GpgSignFailed { detail }) => {
                let mut body = vec![
                    i18n.t_fmt("dialog.gpg_failed.body", &[("label", &label)]),
                    detail.clone(),
                    String::new(),
                ];
                body.extend(
                    i18n.t("dialog.gpg_failed.hint")
                        .lines()
                        .map(ToString::to_string),
                );
                self.set_error_notice(i18n.t_fmt("toast.gpg_failed", &[("label", &label)]));
                self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
                    i18n.t("dialog.gpg_failed.title"),
                    body,
                    vec![ChoiceOption::new(
                        i18n.t("common.close"),
                        Some('c'),
                        Vec::new(),
                    )],
                )));
            }
            Some(GitFailure::AuthenticationFailed) => {
                let body = vec![
                    i18n.t_fmt("dialog.auth_failed.body", &[("label", &label)]),
                    String::new(),
                    i18n.t("dialog.auth_failed.https_hint").to_string(),
                    i18n.t("dialog.auth_failed.https_cmd").to_string(),
                    i18n.t("dialog.auth_failed.ssh_hint").to_string(),
                    i18n.t("dialog.auth_failed.ssh_cmd").to_string(),
                    String::new(),
                    i18n.t("dialog.auth_failed.no_store").to_string(),
                ];
                self.set_error_notice(i18n.t_fmt("toast.auth_failed", &[("label", &label)]));
                self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
                    i18n.t("dialog.auth_failed.title"),
                    body,
                    vec![
                        ChoiceOption::new(
                            i18n.t("toast.show_console_btn"),
                            Some('s'),
                            vec![Action::SwitchTab(WorkspaceTab::Console)],
                        ),
                        ChoiceOption::new(i18n.t("common.close"), Some('c'), Vec::new()),
                    ],
                )));
            }
            Some(GitFailure::RemoteAlreadyExists) => {
                let name = match &op {
                    GitOp::AddRemote { name, .. } => name.clone(),
                    GitOp::RenameRemote { new, .. } => new.clone(),
                    _ => String::new(),
                };
                self.set_error_notice(i18n.t_fmt("toast.remote_exists", &[("name", &name)]));
            }
            Some(GitFailure::UpstreamGone { branch, .. }) => {
                self.prompt_set_upstream(&branch);
            }
            Some(GitFailure::Other(msg)) => {
                self.set_error_notice(
                    i18n.t_fmt("toast.op_failed_msg", &[("label", &label), ("error", &msg)]),
                );
            }
            Some(GitFailure::PatchDoesNotApply { detail }) => {
                self.set_error_notice(i18n.t_fmt(
                    "toast.op_failed_msg",
                    &[("label", &label), ("error", &detail)],
                ));
            }
            Some(GitFailure::PatchConflicts { paths }) => {
                // `git apply --3way` left unmerged entries: resolve them in the
                // Commit tab's Conflicts group (three-pane merge).
                let count = paths.len().max(1).to_string();
                let text = i18n.t_fmt("toast.patch_conflicts", &[("count", &count)]);
                self.set_error_notice(text.clone());
                let mut resolve = vec![Action::SwitchTab(WorkspaceTab::Commit)];
                if let [one] = paths.as_slice() {
                    resolve.push(Action::OpenConflictResolver(one.clone()));
                }
                self.notification = Some(Notification {
                    text,
                    is_error: true,
                    action: Some((i18n.t("toast.resolve_conflicts_btn").into(), resolve)),
                });
                effects.push(Effect::RefreshRepoAndStage);
            }
            Some(
                GitFailure::BranchCheckedOutInWorktree { .. }
                | GitFailure::WorktreeDirty
                | GitFailure::WorktreeLocked,
            ) => self.set_error_notice(i18n.t_fmt("toast.op_failed", &[("label", &label)])),
            None => self.set_error_notice(i18n.t_fmt("toast.op_failed", &[("label", &label)])),
        }

        // If a Branch Cleanup batch DeleteBranch sequence stopped partway through,
        // still attach an Undo/Restore toast for all preceding branches already deleted.
        if let GitOp::DeleteBranch { name, .. } = &op
            && !self.pending_batch_branch_deletes.is_empty()
        {
            let batch = std::mem::take(&mut self.pending_batch_branch_deletes);
            if let Some(failed_idx) = batch.iter().position(|(b, _)| b == name)
                && failed_idx > 0
            {
                let restore_ops: Vec<GitOp> = batch[..failed_idx]
                    .iter()
                    .map(|(b, tip)| GitOp::RestoreBranch {
                        name: b.clone(),
                        oid: *tip,
                    })
                    .collect();
                let count_s = restore_ops.len().to_string();
                self.notification = Some(Notification {
                    text: i18n.t_fmt(
                        "toast.deleted_branches_partial",
                        &[("count", &count_s), ("failed", name)],
                    ),
                    is_error: true,
                    action: Some((
                        i18n.t_fmt("toast.restore_branches_batch_btn", &[("count", &count_s)]),
                        vec![Action::RunGitOp(GitOp::Sequence(restore_ops))],
                    )),
                });
            }
        }
    }

    fn notify_deleted_tag(&mut self, name: &str, tip: Oid) {
        let short_s = tip.short();
        self.notification = Some(Notification {
            text: self
                .i18n
                .t_fmt("toast.deleted_tag", &[("name", name), ("short", &short_s)]),
            is_error: false,
            action: Some((
                self.i18n.t("toast.restore_tag_btn").into(),
                vec![Action::RunGitOp(GitOp::RestoreTag {
                    name: name.to_string(),
                    oid: tip,
                })],
            )),
        });
    }

    fn notify_push_summary(
        &mut self,
        branch: &str,
        remote: &str,
        remote_branch: &str,
        stdout: &[String],
    ) {
        let expected_commits = self.last_push_expected_commits.take();
        let parsed = parse_push_porcelain(stdout);
        let target_branch = if remote_branch.is_empty() {
            branch
        } else {
            remote_branch
        };
        let target = format!("{remote}/{target_branch}");

        let range_commits = parsed.commit_range.as_deref().and_then(|r| {
            let (old_hex, new_hex) = r.split_once("...").or_else(|| r.split_once(".."))?;
            let snap = self.snapshot()?;
            let old_oid = snap.resolve_revision(old_hex)?;
            let new_oid = snap.resolve_revision(new_hex)?;
            Some(snap.count_exclusive(new_oid, old_oid))
        });

        let mut parts = Vec::new();
        if let Some(new_b) = &parsed.new_branch {
            let full_new = format!("{remote}/{new_b}");
            parts.push(
                self.i18n
                    .t_fmt("toast.push_summary.new_branch", &[("target", &full_new)]),
            );
            if let Some(count) = expected_commits.filter(|&n| n > 0) {
                let c_s = count.to_string();
                parts.push(
                    self.i18n
                        .t_fmt("toast.push_summary.commits", &[("count", &c_s)]),
                );
            }
        } else if parsed.branch_up_to_date {
            parts.push(
                self.i18n
                    .t_fmt("toast.push_summary.up_to_date", &[("target", &target)]),
            );
        } else if let Some(count) = range_commits.or(expected_commits) {
            let c_s = count.to_string();
            let commits_part = self
                .i18n
                .t_fmt("toast.push_summary.commits", &[("count", &c_s)]);
            parts.push(self.i18n.t_fmt(
                "toast.push_summary.pushed_to",
                &[("commits", &commits_part), ("target", &target)],
            ));
        } else {
            parts.push(self.i18n.t_fmt(
                "toast.push_summary.pushed_branch",
                &[("branch", branch), ("target", &target)],
            ));
        }

        if parsed.pushed_tags > 0 {
            let t_s = parsed.pushed_tags.to_string();
            parts.push(
                self.i18n
                    .t_fmt("toast.push_summary.tags", &[("count", &t_s)]),
            );
        }

        let summary = parts.join(" · ");
        self.status_notice = Some(summary);
    }

    fn apply_uncommitted_merge_or_pull(
        &mut self,
        prepared_message: Option<&str>,
        squash: bool,
        effects: &mut Vec<Effect>,
    ) {
        let msg = prepared_message.unwrap_or_default();
        let now = self.now();
        self.stage_workbench.apply_prepared_message(msg, now);
        effects.extend(self.dispatch(Action::SwitchTab(WorkspaceTab::Commit)));
        let key = if squash {
            "toast.squash_staged"
        } else {
            "toast.merge_staged"
        };
        self.status_notice = Some(self.i18n.t(key).to_string());
    }

    fn handle_rebase_paused_for_edit(&mut self, effects: &mut Vec<Effect>) {
        self.stage_workbench.set_amend_flag(true);
        effects.extend(self.dispatch(Action::SwitchTab(WorkspaceTab::Commit)));
        self.status_notice = Some(self.i18n.t("toast.rebase_edit_paused").to_string());
    }
}
