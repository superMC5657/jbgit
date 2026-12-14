use jbgit_core::{
    FastForward, GitFailure, GitOp, MergeOptions, OngoingKind, OngoingStep, PushForce,
    RebaseOptions, WorkspaceTab, matches_protected_branch_patterns,
};

use super::GitOutcomeContext;
use crate::app::{Action, AppState, Effect, Notification};
use crate::dialogs::{ChoiceDialog, ChoiceOption, Dialog};

impl AppState {
    /// Failure half of [`Self::apply_git_outcome`]: classified [`GitFailure`] handling.
    pub(super) fn apply_git_failure(
        &mut self,
        context: GitOutcomeContext,
        effects: &mut Vec<Effect>,
    ) {
        let GitOutcomeContext { op, outcome, label } = context;
        let is_smart = matches!(outcome.op, GitOp::Smart(_));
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
}
