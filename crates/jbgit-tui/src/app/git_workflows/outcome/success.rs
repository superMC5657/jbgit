use jbgit_core::{GitOp, OngoingStep, is_protected_branch};

use super::GitOutcomeContext;
use crate::app::{Action, AppState, Effect, Notification};
use crate::dialogs::{ChoiceDialog, ChoiceOption, Dialog};

impl AppState {
    /// Success half of [`Self::apply_git_outcome`]: per-op toasts and follow-ups.
    pub(super) fn apply_git_success(
        &mut self,
        context: GitOutcomeContext,
        effects: &mut Vec<Effect>,
    ) {
        let GitOutcomeContext { op, outcome, label } = context;
        self.status_notice = Some(self.i18n.t_fmt("toast.op_done", &[("label", &label)]));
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
                if !ops.is_empty() && ops.iter().all(|o| matches!(o, GitOp::DeleteBranch { .. })) {
                    let restore_ops: Vec<GitOp> = ops
                        .iter()
                        .filter_map(|o| match o {
                            GitOp::DeleteBranch { name, tip, .. } => Some(GitOp::RestoreBranch {
                                name: name.clone(),
                                oid: *tip,
                            }),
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
                            self.i18n
                                .t_fmt("toast.restore_branches_batch_btn", &[("count", &count_s)]),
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
                if options.leaves_changes_uncommitted() && outcome.prepared_message.is_some() =>
            {
                self.apply_uncommitted_merge_or_pull(
                    outcome.prepared_message.as_deref(),
                    options.squash,
                    effects,
                );
            }
            GitOp::Merge { options, .. }
                if options.leaves_changes_uncommitted() && outcome.prepared_message.is_some() =>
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
                self.status_notice = Some(self.i18n.t_fmt("toast.remote_added", &[("name", name)]));
                self.select_remote_in_modal(name);
            }
            GitOp::RenameRemote { new, .. } => self.select_remote_in_modal(new),
            GitOp::AddWorktree { .. } | GitOp::RemoveWorktree { .. } | GitOp::PruneWorktrees => {
                self.on_worktree_op_succeeded(&op)
            }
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
    }
}
