use jbgit_core::{GitOp, Oid, PaneId, RebaseOptions, RefKind, WorkspaceTab};

use crate::app::{Action, AppState, Effect, ModalLayer};
use crate::branches_popup::first_selectable_row;
use crate::dialogs::{
    ChoiceDialog, ChoiceOption, DeleteTagRemoteProbe, Dialog, InputDialog, InputIntent,
    InputValidation,
};

impl AppState {
    pub(super) fn dispatch_branch_action(
        &mut self,
        action: &Action,
        effects: &mut Vec<Effect>,
    ) -> bool {
        match action {
            Action::OpenBranchesPopup { query } => {
                self.modal_stack
                    .retain(|l| !matches!(l, ModalLayer::ContextMenu { .. }));
                let selected = first_selectable_row(self, query);
                self.push_modal(ModalLayer::BranchesPopup {
                    query: query.clone(),
                    selected,
                });
            }
            Action::ToggleFavoriteRef { full, short } => {
                let on = self.log.branches.settings.favorites.toggle(full, short);
                self.log.branches.save_settings();
                let snap = self.repo_snapshot.clone();
                self.log.branches.sync_model(snap.as_ref(), true);
                let popup_reselect =
                    self.modal_stack
                        .iter()
                        .enumerate()
                        .rev()
                        .find_map(|(i, layer)| {
                            if let ModalLayer::BranchesPopup { query, selected } = layer {
                                Some((i, query.clone(), *selected))
                            } else {
                                None
                            }
                        });
                if let Some((layer_idx, query, old_selected)) = popup_reselect {
                    let rows = crate::branches_popup::build_popup_rows(self, &query);
                    if let Some((new_idx, _)) = rows
                        .iter()
                        .enumerate()
                        .filter(|(_, r)| {
                            matches!(
                                r,
                                crate::branches_popup::PopupRow::Branch(b) if b.full_ref == *full
                            )
                        })
                        .min_by_key(|(idx, _)| idx.abs_diff(old_selected))
                        && let Some(ModalLayer::BranchesPopup { selected, .. }) =
                            self.modal_stack.iter_mut().nth(layer_idx)
                    {
                        *selected = new_idx;
                    }
                }
                self.status_notice = Some(self.i18n.t_fmt(
                    if on {
                        "toast.favorite_added"
                    } else {
                        "toast.favorite_removed"
                    },
                    &[("name", short)],
                ));
            }
            Action::CheckoutRemoteBranch { remote_ref } => {
                self.checkout_remote(remote_ref, effects)
            }
            Action::CheckoutAndRebaseRemoteBranch { remote_ref } => {
                self.checkout_and_rebase_remote(remote_ref, effects);
            }
            Action::CheckoutRevisionExpr(expr) => {
                let is_local = self
                    .snapshot()
                    .is_some_and(|s| s.local_branch(expr).is_some());
                self.start_git_op(
                    GitOp::Checkout {
                        target: expr.clone(),
                        detach: !is_local,
                    },
                    effects,
                );
            }
            Action::CompareWithCurrent { branch } => self.compare_with_current(branch),
            Action::PromptCompareWithBranch { left } => self.prompt_compare_with_branch(left),
            Action::CompareBranches { left, right } => self.compare_branches(left, right),
            Action::CycleBranchCompareDirection => {
                let _ = self.log.cycle_branch_compare_direction(
                    self.repo_snapshot.as_ref(),
                    &self.branch_colors,
                    self.async_graph_enabled,
                    &self.i18n,
                    &mut self.status_notice,
                );
            }
            Action::ToggleBranchCompareTreeDiff => {
                if self
                    .log
                    .toggle_branch_compare_tree_diff(&self.i18n, &mut self.status_notice)
                    && self
                        .log
                        .branch_compare
                        .as_ref()
                        .is_some_and(|bc| bc.tree_diff)
                {
                    self.set_focus(WorkspaceTab::Log, PaneId::LogChangesTree);
                }
            }
            Action::CloseBranchCompare => {
                self.log.close_branch_compare(
                    self.repo_snapshot.as_ref(),
                    &self.branch_colors,
                    self.async_graph_enabled,
                );
            }
            Action::PromptSetUpstream { branch } => self.prompt_set_upstream(branch),
            Action::OpenBranchCleanup => self.open_branch_cleanup(),
            Action::BranchCleanupMove(delta) => {
                if let Some(bc) = self.modal_stack.branch_cleanup_mut() {
                    bc.move_by(*delta);
                }
            }
            Action::BranchCleanupSelect(idx) => {
                if let Some(bc) = self.modal_stack.branch_cleanup_mut() {
                    bc.select(*idx);
                }
            }
            Action::BranchCleanupToggle => {
                if let Some(bc) = self.modal_stack.branch_cleanup_mut() {
                    bc.toggle_current();
                }
            }
            Action::BranchCleanupToggleAll => {
                if let Some(bc) = self.modal_stack.branch_cleanup_mut() {
                    bc.toggle_all();
                }
            }
            Action::BranchCleanupCycleBase => {
                let snap = self.repo_snapshot.clone();
                let extra = self.config.jbgit.push.protected_branches.clone();
                if let Some(snap) = snap.as_deref()
                    && let Some(bc) = self.modal_stack.branch_cleanup_mut()
                {
                    bc.cycle_base(snap, &extra);
                }
            }
            Action::BranchCleanupConfirm => {
                let op = self
                    .modal_stack
                    .branch_cleanup_mut()
                    .and_then(|bc| bc.delete_op());
                if let Some(op) = op {
                    if let GitOp::Sequence(ops) = &op {
                        self.pending_batch_branch_deletes = ops
                            .iter()
                            .filter_map(|o| match o {
                                GitOp::DeleteBranch { name, tip, .. } => Some((name.clone(), *tip)),
                                _ => None,
                            })
                            .collect();
                    } else {
                        self.pending_batch_branch_deletes.clear();
                    }
                    self.modal_stack.pop();
                    self.start_git_op(op, effects);
                }
            }
            Action::CompareVersions { base, target } => {
                self.set_focus(WorkspaceTab::Log, PaneId::LogChangesTree);
                self.log.start_compare_versions(
                    *base,
                    *target,
                    &self.i18n,
                    &mut self.status_notice,
                );
            }
            Action::CompareWithLocal { target } => {
                self.start_compare_with_local(*target, None, None);
            }
            Action::CompareDirWithLocal {
                target,
                path_prefix,
            } => {
                self.start_compare_with_local(*target, None, Some(path_prefix.clone()));
            }
            Action::CompareFileWithLocal { target, path } => {
                self.start_compare_with_local(*target, Some(path.clone()), None);
            }
            Action::PromptDeleteBranch { name } => self.prompt_delete_branch(name, effects),
            Action::PromptDeleteTag { name } => self.prompt_delete_tag(name, effects),
            _ => return false,
        }
        true
    }

    fn start_compare_with_local(
        &mut self,
        target: Oid,
        select_path: Option<String>,
        path_prefix: Option<String>,
    ) {
        self.set_focus(WorkspaceTab::Log, PaneId::LogChangesTree);
        self.log.start_compare_with_local(
            target,
            select_path,
            path_prefix,
            &self.i18n,
            &mut self.status_notice,
        );
    }

    fn checkout_remote(&mut self, remote_ref: &str, effects: &mut Vec<Effect>) {
        let Some(snap) = self.repo_snapshot.clone() else {
            return;
        };
        let Some(remote) = snap
            .refs
            .iter()
            .find(|r| r.kind == RefKind::RemoteBranch && r.name == remote_ref)
        else {
            self.status_notice = Some(
                self.i18n
                    .t_fmt("toast.remote_not_found", &[("name", remote_ref)]),
            );
            return;
        };
        let local_name = snap
            .split_tracking(remote_ref)
            .map(|(_, b)| b)
            .unwrap_or_else(|| remote_ref.split_once('/').map_or(remote_ref, |(_, b)| b))
            .to_string();
        let op = match snap.local_branch(&local_name) {
            None => GitOp::CheckoutNewBranch {
                name: local_name,
                start: remote_ref.to_string(),
                track: true,
                force: false,
            },
            Some(l) if l.target_oid == remote.target_oid => GitOp::Checkout {
                target: local_name,
                detach: false,
            },
            Some(l) => {
                let ahead = snap.count_exclusive(l.target_oid, remote.target_oid);
                if ahead == 0 {
                    // Local is behind: fast-forward it to the remote tip.
                    GitOp::CheckoutResetBranch {
                        name: local_name,
                        start: remote_ref.to_string(),
                    }
                } else {
                    let existing: Vec<String> = snap
                        .local_branch_names()
                        .iter()
                        .map(|s| s.to_string())
                        .collect();
                    let suggestion = (1..)
                        .map(|i| format!("{local_name}-{i}"))
                        .find(|n| !existing.contains(n))
                        .unwrap_or_default();
                    let behind = snap.count_exclusive(remote.target_oid, l.target_oid);
                    let ahead_s = ahead.to_string();
                    let behind_s = behind.to_string();
                    let i18n = self.i18n.clone();
                    self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
                        i18n.t_fmt(
                            "dialog.diverged_checkout.title",
                            &[("remote_ref", remote_ref)],
                        ),
                        vec![
                            i18n.t_fmt(
                                "dialog.diverged_checkout.prompt",
                                &[("local", &local_name)],
                            ),
                            i18n.t_fmt(
                                "dialog.diverged_checkout.counts",
                                &[
                                    ("ahead", &ahead_s),
                                    ("remote_ref", remote_ref),
                                    ("behind", &behind_s),
                                ],
                            ),
                        ],
                        vec![
                            ChoiceOption::new(
                                i18n.t_fmt(
                                    "dialog.diverged_checkout.checkout_local",
                                    &[("local", &local_name)],
                                ),
                                Some('l'),
                                vec![Action::RunGitOp(GitOp::Checkout {
                                    target: local_name.clone(),
                                    detach: false,
                                })],
                            ),
                            ChoiceOption::new(
                                i18n.t_fmt(
                                    "dialog.diverged_checkout.reset_to_remote",
                                    &[("local", &local_name), ("remote_ref", remote_ref)],
                                ),
                                Some('r'),
                                vec![Action::RunGitOp(GitOp::CheckoutResetBranch {
                                    name: local_name.clone(),
                                    start: remote_ref.to_string(),
                                })],
                            )
                            .detail(i18n.t_fmt(
                                "dialog.diverged_checkout.drops_commits",
                                &[("ahead", &ahead_s)],
                            ))
                            .danger(),
                            ChoiceOption::new(
                                i18n.t("dialog.diverged_checkout.new_branch"),
                                Some('n'),
                                vec![Action::OpenDialog(Box::new(Dialog::Input(
                                    InputDialog::new(
                                        i18n.t_fmt(
                                            "dialog.diverged_checkout.new_branch_title",
                                            &[("remote_ref", remote_ref)],
                                        ),
                                        i18n.t("dialog.diverged_checkout.new_branch_prompt"),
                                        suggestion,
                                        InputValidation::RefName {
                                            what: "Branch",
                                            existing,
                                        },
                                        InputIntent::RemoteCheckoutAs {
                                            start: remote_ref.to_string(),
                                        },
                                    ),
                                )))],
                            ),
                            ChoiceOption::new(i18n.cancel(), Some('c'), Vec::new()),
                        ],
                    )));
                    return;
                }
            }
        };
        self.start_git_op(op, effects);
    }

    /// `GitCheckoutAndRebaseRemoteBranchWorkflow`: creates/resets the matching
    /// local branch from `remote_ref` and rebases it onto the current branch.
    fn checkout_and_rebase_remote(&mut self, remote_ref: &str, effects: &mut Vec<Effect>) {
        let Some(snap) = self.repo_snapshot.clone() else {
            return;
        };
        let Some(current) = snap.head_branch.clone() else {
            self.set_error_notice(self.i18n.t("menu.branch.choose_other_branch").to_string());
            return;
        };
        let Some(remote) = snap
            .refs
            .iter()
            .find(|r| r.kind == RefKind::RemoteBranch && r.name == remote_ref)
        else {
            self.status_notice = Some(
                self.i18n
                    .t_fmt("toast.remote_not_found", &[("name", remote_ref)]),
            );
            return;
        };
        let local_name = snap
            .split_tracking(remote_ref)
            .map(|(_, short)| short.to_string())
            .unwrap_or_else(|| {
                remote_ref
                    .split_once('/')
                    .map_or(remote_ref, |(_, short)| short)
                    .to_string()
            });
        if current == local_name {
            self.set_error_notice(self.i18n.t_fmt(
                "toast.checkout_rebase_same_current",
                &[("name", &local_name)],
            ));
            return;
        }
        let create_and_rebase = |force: bool| {
            GitOp::Sequence(vec![
                GitOp::CreateBranch {
                    name: local_name.clone(),
                    start: remote_ref.to_string(),
                    force,
                    track: true,
                },
                GitOp::Rebase {
                    options: RebaseOptions::onto(current.clone(), Some(local_name.clone())),
                },
            ])
        };
        match snap.local_branch(&local_name) {
            None => self.start_git_op(create_and_rebase(false), effects),
            Some(l) if l.target_oid == remote.target_oid => {
                self.start_git_op(
                    GitOp::Rebase {
                        options: RebaseOptions::onto(current, Some(local_name)),
                    },
                    effects,
                );
            }
            Some(l) => {
                let ahead = snap.count_exclusive(l.target_oid, remote.target_oid);
                if ahead == 0 {
                    self.start_git_op(create_and_rebase(true), effects);
                } else {
                    let ahead_s = ahead.to_string();
                    let i18n = self.i18n.clone();
                    self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
                        i18n.t_fmt(
                            "dialog.checkout_rebase_remote.title",
                            &[("remote_ref", remote_ref)],
                        ),
                        vec![i18n.t_fmt(
                            "dialog.checkout_rebase_remote.body",
                            &[
                                ("local", &local_name),
                                ("ahead", &ahead_s),
                                ("remote_ref", remote_ref),
                                ("cur", &current),
                            ],
                        )],
                        vec![
                            ChoiceOption::new(
                                i18n.t_fmt(
                                    "dialog.checkout_rebase_remote.keep_local_btn",
                                    &[("local", &local_name)],
                                ),
                                Some('k'),
                                vec![Action::RunGitOp(GitOp::Rebase {
                                    options: RebaseOptions::onto(
                                        current.clone(),
                                        Some(local_name.clone()),
                                    ),
                                })],
                            ),
                            ChoiceOption::new(
                                i18n.t_fmt(
                                    "dialog.checkout_rebase_remote.reset_btn",
                                    &[("remote_ref", remote_ref)],
                                ),
                                Some('r'),
                                vec![Action::RunGitOp(create_and_rebase(true))],
                            )
                            .detail(i18n.t_fmt(
                                "dialog.diverged_checkout.drops_commits",
                                &[("ahead", &ahead_s)],
                            ))
                            .danger(),
                            ChoiceOption::new(i18n.cancel(), Some('c'), Vec::new()),
                        ],
                    )));
                }
            }
        }
    }

    fn compare_branches(&mut self, left: &str, right: &str) {
        self.set_focus(WorkspaceTab::Log, PaneId::LogCommitTable);
        let clear_key = self.branch_compare_clear_key();
        let _ = self.log.compare_branches(
            left,
            right,
            self.repo_snapshot.as_ref(),
            &self.branch_colors,
            self.async_graph_enabled,
            &self.i18n,
            &clear_key,
            &mut self.status_notice,
        );
    }

    /// Display key that restores the Log filter after a directory-history drill-down.
    pub(crate) fn log_restore_filter_key(&self) -> String {
        self.config.keymap.hint_key(
            &[
                crate::config::KeymapScope::Log,
                crate::config::KeymapScope::Global,
            ],
            &crate::keymap::KeyAction::Cancel,
        )
    }

    /// Display key that clears a branch comparison from the Branches pane.
    fn branch_compare_clear_key(&self) -> String {
        self.config.keymap.hint_key(
            &[
                crate::config::KeymapScope::Branch,
                crate::config::KeymapScope::Global,
            ],
            &crate::keymap::KeyAction::Cancel,
        )
    }

    fn prompt_compare_with_branch(&mut self, left: &str) {
        let Some(snap) = self.repo_snapshot.clone() else {
            return;
        };
        let mut candidates: Vec<String> = snap
            .refs
            .iter()
            .filter(|r| {
                matches!(
                    r.kind,
                    RefKind::LocalBranch | RefKind::RemoteBranch | RefKind::Tag
                ) && r.name != left
            })
            .map(|r| r.name.clone())
            .collect();
        candidates.sort();
        candidates.dedup();
        if candidates.is_empty() {
            self.status_notice = Some(self.i18n.t("toast.no_other_branches_to_compare").into());
            return;
        }
        let i18n = self.i18n.clone();
        let mut opts: Vec<ChoiceOption> = candidates
            .into_iter()
            .take(24)
            .map(|right| {
                ChoiceOption::new(
                    right.clone(),
                    None,
                    vec![Action::CompareBranches {
                        left: left.to_string(),
                        right,
                    }],
                )
            })
            .collect();
        opts.push(ChoiceOption::new(i18n.cancel(), Some('c'), Vec::new()));
        self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
            i18n.t_fmt("dialog.compare_with.title", &[("branch", left)]),
            vec![i18n.t_fmt("dialog.compare_with.prompt", &[("branch", left)])],
            opts,
        )));
    }

    pub(super) fn prompt_set_upstream(&mut self, branch: &str) {
        let Some(snap) = self.repo_snapshot.clone() else {
            return;
        };
        let mut remotes: Vec<String> = snap
            .refs
            .iter()
            .filter(|r| r.kind == RefKind::RemoteBranch)
            .map(|r| r.name.clone())
            .collect();
        if remotes.is_empty() {
            self.status_notice = Some(self.i18n.t("menu.branch.no_remote_branches").into());
            return;
        }
        let preferred = format!("{}/{branch}", self.default_remote());
        remotes.sort_by(|a, b| {
            (b == &preferred)
                .cmp(&(a == &preferred))
                .then_with(|| jbgit_core::natural_cmp(a, b))
        });
        let i18n = self.i18n.clone();
        let mut opts: Vec<ChoiceOption> = remotes
            .into_iter()
            .take(24)
            .map(|upstream| {
                ChoiceOption::new(
                    upstream.clone(),
                    None,
                    vec![Action::RunGitOp(GitOp::SetUpstream {
                        branch: branch.to_string(),
                        upstream,
                    })],
                )
            })
            .collect();
        opts.push(ChoiceOption::new(i18n.cancel(), Some('c'), Vec::new()));
        self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
            i18n.t_fmt("dialog.set_upstream.title", &[("branch", branch)]),
            vec![i18n.t_fmt("dialog.set_upstream.prompt", &[("branch", branch)])],
            opts,
        )));
    }

    fn open_branch_cleanup(&mut self) {
        let Some(snap) = self.repo_snapshot.clone() else {
            return;
        };
        self.modal_stack.retain(|l| {
            !matches!(
                l,
                ModalLayer::ContextMenu { .. } | ModalLayer::BranchCleanup(_)
            )
        });
        self.blur_active_pane(false);
        let bc = crate::branch_cleanup::BranchCleanupState::for_snapshot(
            &snap,
            &self.config.jbgit.push.protected_branches,
        );
        self.push_modal(ModalLayer::BranchCleanup(Box::new(bc)));
    }

    fn compare_with_current(&mut self, branch: &str) {
        self.set_focus(WorkspaceTab::Log, PaneId::LogCommitTable);
        let clear_key = self.branch_compare_clear_key();
        let _ = self.log.compare_with_current(
            branch,
            self.repo_snapshot.as_ref(),
            &self.branch_colors,
            self.async_graph_enabled,
            &self.i18n,
            &clear_key,
            &mut self.status_notice,
        );
    }

    fn prompt_delete_branch(&mut self, name: &str, effects: &mut Vec<Effect>) {
        let Some(snap) = self.repo_snapshot.clone() else {
            return;
        };
        let Some(local) = snap.local_branch(name) else {
            self.status_notice = Some(self.i18n.t_fmt("toast.branch_not_found", &[("name", name)]));
            return;
        };
        if local.is_head {
            self.status_notice = Some(
                self.i18n
                    .t_fmt("toast.cannot_delete_current", &[("name", name)]),
            );
            return;
        }
        let tip = local.target_oid;
        let unmerged_head = snap.head_oid.map(|h| snap.count_exclusive(tip, h));
        let upstream_oid = local
            .upstream
            .as_ref()
            .and_then(|u| {
                snap.refs
                    .iter()
                    .find(|r| r.kind == RefKind::RemoteBranch && &r.name == u)
            })
            .map(|r| r.target_oid);
        let unmerged_up = upstream_oid.map(|u| snap.count_exclusive(tip, u));
        let merged = unmerged_head == Some(0) || unmerged_up == Some(0);
        if merged {
            self.start_git_op(
                GitOp::DeleteBranch {
                    name: name.to_string(),
                    force: false,
                    tip,
                },
                effects,
            );
            return;
        }
        let count = unmerged_head.unwrap_or(0).max(unmerged_up.unwrap_or(0));
        let count_s = count.to_string();
        let prompt_key = if local.upstream.is_some() {
            "dialog.confirm_delete.prompt_unmerged_upstream"
        } else {
            "dialog.confirm_delete.prompt_unmerged_head"
        };
        let exclude_oid = if unmerged_up.unwrap_or(0) > unmerged_head.unwrap_or(0) {
            upstream_oid.or(snap.head_oid)
        } else {
            snap.head_oid.or(upstream_oid)
        };
        let i18n = self.i18n.clone();
        let mut body = vec![i18n.t_fmt(prompt_key, &[("name", name), ("count", &count_s)])];
        if let Some(ex) = exclude_oid {
            const PREVIEW_LIMIT: usize = 8;
            let commits = snap.exclusive_commits(tip, ex, PREVIEW_LIMIT);
            for c in &commits {
                body.push(format!("  • {} {}", c.oid.short(), c.subject));
            }
            if count > commits.len() && !commits.is_empty() {
                let more = (count - commits.len()).to_string();
                body.push(i18n.t_fmt("dialog.confirm_delete.and_more", &[("count", &more)]));
            }
        }
        body.push(i18n.t("dialog.confirm_delete.warn_unmerged").into());
        self.push_dialog(Dialog::Choice(ChoiceDialog::confirm(
            i18n.t("dialog.confirm_delete.title_unmerged"),
            body,
            i18n.t("dialog.confirm_delete.force_delete_btn"),
            i18n.cancel(),
            vec![Action::RunGitOp(GitOp::DeleteBranch {
                name: name.to_string(),
                force: true,
                tip,
            })],
        )));
    }

    fn prompt_delete_tag(&mut self, name: &str, effects: &mut Vec<Effect>) {
        let Some(snap) = self.repo_snapshot.clone() else {
            return;
        };
        let Some(tag_ref) = snap
            .refs
            .iter()
            .find(|r| r.kind == RefKind::Tag && r.name == name)
        else {
            self.status_notice = Some(self.i18n.t_fmt("toast.tag_not_found", &[("name", name)]));
            return;
        };
        let tip = tag_ref.target_oid;
        let i18n = self.i18n.clone();
        let short = tip.short();
        let mut dlg = ChoiceDialog::confirm(
            i18n.t("dialog.delete_tag.title"),
            vec![i18n.t_fmt(
                "dialog.delete_tag.body",
                &[("name", name), ("short", &short)],
            )],
            i18n.t("dialog.delete_tag.confirm_btn"),
            i18n.cancel(),
            vec![Action::RunGitOp(GitOp::DeleteTag {
                name: name.to_string(),
                tip,
            })],
        );
        if let Some(remote) = self.available_remotes().into_iter().next() {
            dlg.remote_tag_probe = Some(DeleteTagRemoteProbe {
                name: name.to_string(),
                tip,
                remote: remote.clone(),
            });
            effects.push(Effect::CheckRemoteTag {
                remote,
                tag: name.to_string(),
            });
        }
        self.push_dialog(Dialog::Choice(dlg));
    }
}
