//! Git action dispatch: Git write operations, comparison / conflict-merge
//! workflows, and follow-up dialogs driven by operation outcomes (Smart
//! Operation, unmerged delete guard, merged-branch cleanup, `[Restore Branch]`).

mod branches;
mod conflict;
mod outcome;
mod remote_ops;
mod update_project;

use std::collections::HashSet;

use jbgit_core::{
    GitOp, Oid, OngoingKind, PaneId, RepoSnapshot, RewritePlan, StageNodeKind, StageTreeRowKind,
    WorkspaceTab,
};

use crate::app::{Action, AppState, Effect, ModalLayer};
use crate::dialogs::{ChoiceDialog, ChoiceOption, Dialog};

impl AppState {
    pub(crate) fn snapshot(&self) -> Option<&RepoSnapshot> {
        self.repo_snapshot.as_deref()
    }

    pub(crate) fn ongoing_kind(&self) -> Option<OngoingKind> {
        self.snapshot()
            .and_then(|s| OngoingKind::from_state(&s.state))
    }

    pub(crate) fn is_bisecting(&self) -> bool {
        self.snapshot()
            .is_some_and(|s| s.state == jbgit_core::RepositoryState::Bisect)
    }

    pub(crate) fn conflicted_count(&self) -> usize {
        self.stage_workbench
            .status()
            .map_or(0, |s| s.conflicted.len())
    }

    pub(crate) fn has_staged_changes(&self) -> bool {
        self.stage_workbench
            .status()
            .is_some_and(|s| !s.staged.is_empty())
    }

    /// Fails with a user-facing reason when a write operation must not start.
    pub(crate) fn require_no_ongoing(&self) -> Result<(), String> {
        match self.ongoing_kind() {
            Some(k) => {
                let kind_title = self.i18n.ongoing_title(k);
                let kind_str = if self.i18n.lang == "en-US" {
                    kind_title.to_lowercase()
                } else {
                    kind_title.to_string()
                };
                Err(self
                    .i18n
                    .t_fmt("toast.ongoing_blocked", &[("kind", &kind_str)]))
            }
            None => Ok(()),
        }
    }

    pub(crate) fn is_ancestor_of_head(&self, oid: Oid) -> bool {
        self.snapshot()
            .and_then(|s| s.head_oid.map(|h| s.reaches(h, oid)))
            .unwrap_or(false)
    }

    /// Plan for rewriting `oldest..HEAD` along the first-parent chain.
    pub(crate) fn rewrite_plan(&self, oldest: Oid, verb: &str) -> Result<RewritePlan, String> {
        let snap = self
            .snapshot()
            .ok_or_else(|| self.i18n.t("toast.repo_not_loaded").to_string())?;
        self.require_no_ongoing()?;
        snap.plan_rewrite_typed(oldest)
            .map_err(|err| self.i18n.rewrite_plan_error(&err, verb))
    }

    /// Selected Log commits ordered oldest → newest (topological).
    pub(crate) fn selected_commits_oldest_first(&self) -> Vec<Oid> {
        let Some(snap) = self.snapshot() else {
            return Vec::new();
        };
        let selected: HashSet<Oid> = self
            .log
            .graph
            .selected_oids(self.repo_snapshot.as_ref())
            .into_iter()
            .collect();
        snap.commits
            .iter()
            .rev()
            .filter(|c| selected.contains(&c.oid))
            .map(|c| c.oid)
            .collect()
    }

    fn start_git_op(&mut self, op: GitOp, effects: &mut Vec<Effect>) {
        if op.may_change_head() {
            self.head_switch_ops_running += 1;
        }
        let label = self.i18n.git_op_label(&op);
        self.status_notice = Some(self.i18n.t_fmt("toast.op_running", &[("label", &label)]));
        self.notification = None;
        effects.push(Effect::GitOp(op));
    }

    pub(super) fn push_dialog(&mut self, d: Dialog) {
        self.push_modal(ModalLayer::Dialog(Box::new(d)));
    }

    fn run_actions(&mut self, actions: Vec<Action>, effects: &mut Vec<Effect>) {
        for a in actions {
            effects.extend(self.dispatch(a));
        }
    }

    pub(crate) fn dispatch_git_action(
        &mut self,
        action: &Action,
        effects: &mut Vec<Effect>,
    ) -> bool {
        self.dispatch_git_core_action(action, effects)
            || self.dispatch_branch_action(action, effects)
            || self.dispatch_conflict_action(action, effects)
            || self.dispatch_remote_op_action(action, effects)
    }

    fn dispatch_git_core_action(&mut self, action: &Action, effects: &mut Vec<Effect>) -> bool {
        match action {
            Action::OpenSubmenu {
                parent,
                items,
                depth,
            } => {
                while matches!(
                    self.modal_stack.last(),
                    Some(ModalLayer::ContextMenu { depth: d, .. }) if *d >= *depth
                ) {
                    self.modal_stack.pop();
                }
                if !items.is_empty() {
                    let selected = crate::app::initial_menu_selection(items);
                    self.modal_stack.push(ModalLayer::ContextMenu {
                        anchor: (parent.rect.right(), parent.row_y),
                        items: items.clone(),
                        selected,
                        depth: *depth,
                        parent: Some(*parent),
                    });
                }
            }
            Action::Notice(text) => self.status_notice = Some(text.clone()),
            Action::RunGitOp(op) => self.start_git_op(op.clone(), effects),
            Action::OpenDialog(d) => {
                self.push_dialog((**d).clone());
                self.sync_rebase_todo_preview(effects);
            }
            Action::DialogConfirm => {
                if self.answer_credential(true) {
                    return true;
                }
                let actions_opt = {
                    let Some(ModalLayer::Dialog(d)) = self.modal_stack.last() else {
                        return true;
                    };
                    d.confirm_actions(&self.i18n)
                };
                match actions_opt {
                    Some(actions) => {
                        self.modal_stack.pop();
                        self.run_actions(actions, effects);
                    }
                    None => {
                        if let Some(ModalLayer::Dialog(d)) = self.modal_stack.last_mut() {
                            if let Dialog::Input(i) = d.as_ref()
                                && let Some(err) = i.error(&self.i18n)
                            {
                                self.status_notice = Some(err);
                            } else if let Dialog::RebaseTodo(r) = d.as_ref()
                                && let Some(err) = r.error(&self.i18n)
                            {
                                self.status_notice = Some(err);
                            } else if let Dialog::Merge(m) = d.as_ref()
                                && let Some(err) = m.error(&self.i18n)
                            {
                                self.status_notice = Some(err);
                            } else if let Dialog::Pull(p) = d.as_ref()
                                && let Some(err) = p.error(&self.i18n)
                            {
                                self.status_notice = Some(err);
                            } else if let Dialog::Rebase(r) = d.as_ref()
                                && let Some(err) = r.error(&self.i18n)
                            {
                                self.status_notice = Some(err);
                            } else if let Dialog::CreatePatch(cp) = d.as_ref()
                                && let Some(err) = cp.error(&self.i18n)
                            {
                                self.status_notice = Some(err);
                            } else if let Dialog::Identity(id) = d.as_mut() {
                                id.validation_shown = true;
                                if let Some(err) = id.error(&self.i18n) {
                                    self.status_notice = Some(err);
                                }
                            }
                        }
                    }
                }
            }
            Action::SetTodoMessage { idx, message } => {
                if let Some(ModalLayer::Dialog(d)) = self
                    .modal_stack
                    .iter_mut()
                    .rev()
                    .find(|l| matches!(l, ModalLayer::Dialog(d) if matches!(d.as_ref(), Dialog::RebaseTodo(_))))
                    && let Dialog::RebaseTodo(r) = d.as_mut()
                    && let Some(e) = r.entries.get_mut(*idx)
                {
                    e.action = jbgit_core::TodoAction::Reword;
                    e.message = Some(message.clone());
                }
            }
            Action::ConfirmCreatePatchFile {
                source,
                output,
                reverse,
                remember_dir,
            } => {
                let workdir = self.current_workdir();
                let in_worktree = !workdir.as_os_str().is_empty() && output.starts_with(&workdir);
                let exists = output.is_file();
                let run_actions = vec![
                    Action::RememberPatchDir(remember_dir.clone()),
                    Action::RunGitOp(GitOp::CreatePatchFile {
                        source: source.clone(),
                        output: output.clone(),
                        reverse: *reverse,
                    }),
                ];
                if in_worktree || exists {
                    let i18n = self.i18n.clone();
                    let shown = output.display().to_string();
                    let body_key = if in_worktree {
                        "dialog.create_patch.warn_worktree"
                    } else {
                        "dialog.create_patch.warn_overwrite"
                    };
                    self.push_dialog(Dialog::Choice(ChoiceDialog::buttons(
                        i18n.t("dialog.create_patch.title"),
                        vec![i18n.t_fmt(body_key, &[("path", &shown)])],
                        vec![
                            ChoiceOption::new(
                                i18n.t("dialog.create_patch.confirm_write"),
                                Some('w'),
                                run_actions,
                            ),
                            ChoiceOption::new(i18n.t("common.cancel"), Some('c'), Vec::new()),
                        ],
                    )));
                } else {
                    self.run_actions(run_actions, effects);
                }
            }
            Action::UncommitHead => {
                if let Some(warning) =
                    crate::stage_view::undo_head_warning_message(self.snapshot(), &self.i18n)
                {
                    let body: Vec<String> = warning.lines().map(ToString::to_string).collect();
                    let i18n = self.i18n.clone();
                    self.push_dialog(Dialog::Choice(ChoiceDialog::confirm(
                        i18n.t("dialog.undo_commit.title"),
                        body,
                        i18n.t("dialog.undo_commit.confirm_btn"),
                        i18n.cancel(),
                        vec![
                            Action::SwitchTab(WorkspaceTab::Commit),
                            Action::FocusPane(PaneId::CommitMessageEditor),
                            Action::UndoLastCommitConfirmed,
                        ],
                    )));
                } else {
                    self.set_focus(WorkspaceTab::Commit, PaneId::CommitMessageEditor);
                    self.status_notice = Some(self.i18n.t("toast.uncommitting_head").into());
                    effects.push(Effect::UndoLastCommit);
                }
            }
            Action::SaveGitIdentityAndCommit {
                name,
                email,
                global,
                pending_commit,
            } => {
                self.pending_commit_after_identity = pending_commit.clone();
                effects.extend(self.dispatch(Action::RunGitOp(GitOp::SetIdentity {
                    name: name.clone(),
                    email: email.clone(),
                    global: *global,
                })));
            }
            Action::OngoingResolve => {
                self.set_focus(WorkspaceTab::Commit, PaneId::CommitChangesTree);
                let conflicted_paths: Vec<String> = self
                    .stage_workbench
                    .status()
                    .map(|s| s.conflicted.iter().map(|e| e.path.clone()).collect())
                    .unwrap_or_default();
                if conflicted_paths.len() >= 2 {
                    self.open_conflict_queue_modal();
                } else if let Some(path) = conflicted_paths.into_iter().next() {
                    if let Some(pos) = self.stage_workbench.rows().iter().position(|r| {
                        matches!(
                            &r.kind,
                            StageTreeRowKind::File {
                                group_kind: StageNodeKind::Conflicted,
                                path: p,
                                ..
                            } if p == &path
                        )
                    }) {
                        self.stage_workbench.select_row(pos);
                    }
                    let _ = self.dispatch_git_action(&Action::OpenConflictResolver(path), effects);
                } else {
                    self.status_notice = Some(self.i18n.t("toast.no_conflicts_banner").into());
                }
            }
            Action::NotificationActivate => {
                if let Some(n) = self.notification.take()
                    && let Some((_, actions)) = n.action
                {
                    self.run_actions(actions, effects);
                }
            }
            Action::NotificationDismiss => self.notification = None,
            _ => return false,
        }
        true
    }

    pub(crate) fn available_remotes(&self) -> Vec<String> {
        self.snapshot()
            .map(RepoSnapshot::available_remotes)
            .unwrap_or_default()
    }

    /// Current upstream's remote → `origin` → first configured remote.
    pub(crate) fn default_remote(&self) -> String {
        self.snapshot()
            .and_then(RepoSnapshot::default_remote)
            .unwrap_or_else(|| "origin".to_string())
    }
}
