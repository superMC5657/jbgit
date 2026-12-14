use jbgit_core::{GitOp, RefKind, UpdateInfo, UpdateMode};

use crate::app::{Action, AppState, Effect};
use crate::dialogs::{ChoiceDialog, ChoiceOption, Dialog};

/// Stash message used by the engine's Update Project save step.
const UPDATE_PROJECT_STASH_MESSAGE: &str = "jbgit update project";

impl AppState {
    /// `[update] mode` from `jbgit.toml` (`None` = follow `pull.rebase`).
    pub(crate) fn configured_update_mode(&self) -> Option<UpdateMode> {
        self.config.jbgit.update.mode.to_update_mode()
    }

    pub(crate) fn update_project_op(
        &self,
        mode: Option<UpdateMode>,
        update_submodules: bool,
    ) -> GitOp {
        GitOp::UpdateProject {
            mode,
            save_changes: self.config.jbgit.update.save_changes,
            update_other_branches: self.config.jbgit.update.update_other_branches,
            update_submodules,
        }
    }

    /// True when the checked-out branch has no upstream or its upstream ref is `[gone]`.
    pub(crate) fn needs_upstream_picker_for_update(&self) -> bool {
        let Some(snap) = self.snapshot() else {
            return false;
        };
        let Some(head_ref) = snap.head_ref() else {
            return false;
        };
        head_ref.upstream.is_none() || snap.is_upstream_gone(head_ref)
    }

    /// Reason Update Project cannot start (ongoing operation / detached HEAD).
    pub(crate) fn update_project_blocker(&self) -> Option<String> {
        if let Err(msg) = self.require_no_ongoing() {
            return Some(msg);
        }
        if self
            .snapshot()
            .and_then(|s| s.head_branch.as_ref())
            .is_none()
        {
            return Some(self.i18n.t("menu.log.detached_no_branch").to_string());
        }
        None
    }

    pub(super) fn prompt_update_project(&mut self) {
        if let Some(msg) = self.update_project_blocker() {
            self.status_notice = Some(msg);
            return;
        }
        let i18n = self.i18n.clone();
        let has_submodules = self.snapshot().is_some_and(|s| !s.submodules.is_empty());

        // If current branch has no upstream or its upstream ref is [gone], let
        // the user pick a tracking branch first, then run Update Project.
        if self.needs_upstream_picker_for_update()
            && let Some(snap) = self.repo_snapshot.clone()
            && let Some(branch) = snap.head_branch.clone()
        {
            let mut remote_branches: Vec<String> = snap
                .refs
                .iter()
                .filter(|r| r.kind == RefKind::RemoteBranch)
                .map(|r| r.name.clone())
                .collect();
            let preferred = snap.default_remote().map(|r| format!("{r}/{branch}"));
            remote_branches.sort_by(|a, b| {
                match (
                    preferred.as_deref() == Some(a.as_str()),
                    preferred.as_deref() == Some(b.as_str()),
                ) {
                    (true, false) => std::cmp::Ordering::Less,
                    (false, true) => std::cmp::Ordering::Greater,
                    _ => jbgit_core::natural_cmp(a, b),
                }
            });
            if remote_branches.is_empty() {
                self.status_notice = Some(i18n.t_fmt(
                    "toast.update_no_upstream_candidates",
                    &[("branch", &branch)],
                ));
                return;
            }
            let mode = self.configured_update_mode();
            let options = remote_branches
                .iter()
                .take(12)
                .map(|up| {
                    let base_op = GitOp::Sequence(vec![
                        GitOp::SetUpstream {
                            branch: branch.clone(),
                            upstream: up.clone(),
                        },
                        self.update_project_op(mode, false),
                    ]);
                    let sub_op = GitOp::Sequence(vec![
                        GitOp::SetUpstream {
                            branch: branch.clone(),
                            upstream: up.clone(),
                        },
                        self.update_project_op(mode, true),
                    ]);
                    ChoiceOption::new(up.clone(), None, vec![Action::RunGitOp(base_op)])
                        .detail(i18n.t_fmt(
                            "dialog.update_project.track_detail",
                            &[("branch", &branch), ("upstream", up)],
                        ))
                        .when_checked(vec![Action::RunGitOp(sub_op)])
                })
                .collect();
            let is_gone = snap.head_ref().is_some_and(|r| snap.is_upstream_gone(r));
            let body_key = if is_gone {
                "dialog.update_project.upstream_gone_body"
            } else {
                "dialog.update_project.no_upstream_body"
            };
            let mut dlg = ChoiceDialog::radio(
                i18n.t("dialog.update_project.select_upstream_title"),
                vec![i18n.t_fmt(body_key, &[("branch", &branch)])],
                options,
                0,
                i18n.t("dialog.update_project.set_and_update_btn"),
            );
            if has_submodules {
                dlg.checkbox = Some(crate::dialogs::ChoiceCheckbox {
                    label: i18n
                        .t("dialog.update_project.update_submodules")
                        .to_string(),
                    checked: false,
                    checked_actions: Vec::new(),
                });
            }
            self.blur_active_pane(false);
            self.push_dialog(Dialog::Choice(dlg));
            return;
        }

        let modes: [(Option<UpdateMode>, &str, &str, char); 3] = [
            (
                None,
                "dialog.update_project.mode_config",
                "dialog.update_project.mode_config_desc",
                'g',
            ),
            (
                Some(UpdateMode::Merge),
                "dialog.update_project.mode_merge",
                "dialog.update_project.mode_merge_desc",
                'm',
            ),
            (
                Some(UpdateMode::Rebase),
                "dialog.update_project.mode_rebase",
                "dialog.update_project.mode_rebase_desc",
                'r',
            ),
        ];
        let configured = self.configured_update_mode();
        let selected = modes.iter().position(|m| m.0 == configured).unwrap_or(0);
        let options = modes
            .iter()
            .map(|(mode, label, desc, mn)| {
                ChoiceOption::new(
                    i18n.t(label),
                    Some(*mn),
                    vec![Action::RunGitOp(self.update_project_op(*mode, false))],
                )
                .detail(i18n.t(desc))
                .when_checked(vec![Action::RunGitOp(self.update_project_op(*mode, true))])
            })
            .collect();
        let mut body = vec![i18n.t("dialog.update_project.body").to_string()];
        if !self.config.jbgit.update.update_other_branches {
            body.push(i18n.t("dialog.update_project.current_only").to_string());
        }
        let mut dlg = ChoiceDialog::radio(
            i18n.t("dialog.update_project.title"),
            body,
            options,
            selected,
            i18n.t("dialog.update_project.confirm_btn"),
        );
        if has_submodules {
            dlg.checkbox = Some(crate::dialogs::ChoiceCheckbox {
                label: i18n
                    .t("dialog.update_project.update_submodules")
                    .to_string(),
                checked: false,
                checked_actions: Vec::new(),
            });
        }
        self.blur_active_pane(false);
        self.push_dialog(Dialog::Choice(dlg));
    }

    pub(crate) fn prompt_unshallow(&mut self) {
        if let Err(msg) = self.require_no_ongoing() {
            self.status_notice = Some(msg);
            return;
        }
        let Some(snap) = self.repo_snapshot.as_ref() else {
            self.status_notice = Some(self.i18n.t("toast.repo_not_loaded").to_string());
            return;
        };
        if !snap.is_shallow {
            self.status_notice = Some(self.i18n.t("toast.not_shallow").to_string());
            return;
        }
        let Some(remote_name) = snap.default_remote() else {
            self.status_notice = Some(self.i18n.t("toast.no_remote_for_unshallow").to_string());
            return;
        };
        let i18n = self.i18n.clone();
        self.blur_active_pane(false);
        self.push_dialog(Dialog::Choice(ChoiceDialog::confirm_with_default(
            i18n.t("dialog.unshallow.title"),
            vec![i18n.t_fmt("dialog.unshallow.body", &[("remote", &remote_name)])],
            i18n.t("dialog.unshallow.confirm_btn"),
            i18n.cancel(),
            false,
            true,
            vec![Action::RunGitOp(GitOp::Unshallow {
                remote: remote_name,
            })],
        )));
    }

    pub(super) fn notify_update_info(&mut self, info: Option<&UpdateInfo>) {
        let i18n = self.i18n.clone();
        let skipped = info.map(|i| i.skipped.as_slice()).unwrap_or_default();
        let skipped_part = (!skipped.is_empty()).then(|| {
            let names = skipped
                .iter()
                .take(3)
                .map(|s| format!("{} ({})", s.branch, s.reason))
                .collect::<Vec<_>>()
                .join(", ");
            let n_s = skipped.len().to_string();
            i18n.t_fmt(
                "toast.update_skipped",
                &[("count", &n_s), ("names", &names)],
            )
        });
        let Some(info) = info.filter(|i| !i.is_empty()) else {
            let mut text = i18n.t("toast.update_up_to_date").to_string();
            if let Some(s) = skipped_part {
                text = format!("{text} · {s}");
            }
            self.status_notice = Some(text);
            return;
        };
        let c_s = info.new_commits.to_string();
        let f_s = info.files_changed.to_string();
        let mut text = i18n.t_fmt("toast.update_done", &[("commits", &c_s), ("files", &f_s)]);
        if let Some(s) = skipped_part {
            text = format!("{text} · {s}");
        }
        self.status_notice = Some(text);
    }

    /// Pops the stash Update Project kept while the user resolved conflicts.
    pub(crate) fn restore_pending_update_stash(
        &mut self,
        from_snapshot: bool,
        effects: &mut Vec<Effect>,
    ) {
        if !self.pending_update_stash {
            return;
        }
        if self.ongoing_kind().is_some() {
            return;
        }
        self.pending_update_stash = false;
        self.pending_update_stash_restore = false;
        let stashes = self.snapshot().map(|s| s.stashes.as_slice()).unwrap_or(&[]);
        let matched = stashes
            .iter()
            .find(|e| e.message.contains(UPDATE_PROJECT_STASH_MESSAGE))
            .map(|e| e.index);
        let index = match matched {
            Some(idx) => idx,
            // Only fall back to index 0 when invoked immediately after Ongoing
            // finished on a pre-refresh snapshot that had no stashes at all;
            // never pop an unrelated existing stash@{0} or a missing stash after
            // a fresh snapshot arrived.
            None if !from_snapshot && stashes.is_empty() => 0,
            None => return,
        };
        self.start_git_op(
            GitOp::StashApply {
                index,
                pop: true,
                reinstate_index: false,
            },
            effects,
        );
    }
}
