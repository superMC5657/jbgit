mod failure;
mod success;

use jbgit_core::{GitOp, GitOpOutcome, Oid, WorkspaceTab, parse_push_porcelain};

use crate::app::{Action, AppState, Effect, ModalLayer, Notification};
use crate::dialogs::Dialog;

struct GitOutcomeContext {
    outcome: GitOpOutcome,
    /// The underlying operation, unwrapped from GitOp::Smart.
    op: GitOp,
    label: String,
}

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
        let context = GitOutcomeContext {
            label: self.i18n.git_op_label(&outcome.op),
            outcome,
            op,
        };
        if context.outcome.success {
            self.apply_git_success(context, effects);
        } else {
            self.apply_git_failure(context, effects);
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
