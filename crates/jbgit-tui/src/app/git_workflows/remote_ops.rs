use jbgit_core::{
    DiffContext, FileDiffKey, GitOp, MergeOptions, Oid, PullOptions, RebaseOptions, RequestSlotId,
};

use crate::app::{Action, AppState, Effect, ModalLayer};
use crate::dialogs::{Dialog, MergeDialog, PullDialog, RebaseDialog};
use crate::log_view::PushDialogState;

impl AppState {
    pub(super) fn dispatch_remote_op_action(
        &mut self,
        action: &Action,
        effects: &mut Vec<Effect>,
    ) -> bool {
        match action {
            Action::PromptPushCurrentBranch => self.prompt_push_current_branch(effects),
            Action::PromptPush { branch, up_to } => self.prompt_push(branch, *up_to, effects),
            Action::PromptMerge { rev } => self.prompt_merge(rev),
            Action::RememberMergeOptions(options) => {
                let body = options.to_remembered();
                self.remembered_merge_options = Some(MergeOptions::from_remembered(&body));
                if let Some(path) = self.merge_options_path() {
                    crate::app::spawn_background_io("jbgit-opts-writer", move || {
                        let _ = std::fs::write(path, body);
                    });
                }
            }
            Action::PromptPull => self.prompt_pull(),
            Action::RememberPullOptions(options) => {
                let body = options.to_remembered();
                self.remembered_pull_options = Some(PullOptions::from_remembered(&body));
                if let Some(path) = self.pull_options_path() {
                    crate::app::spawn_background_io("jbgit-opts-writer", move || {
                        let _ = std::fs::write(path, body);
                    });
                }
            }
            Action::PullDialogFetch => {
                let remote = if let Some(ModalLayer::Dialog(d)) = self.modal_stack.last_mut()
                    && let Dialog::Pull(p) = d.as_mut()
                {
                    p.fetching = true;
                    p.options.effective_remote().map(ToString::to_string)
                } else {
                    None
                };
                let op = match remote {
                    Some(name) => GitOp::FetchRemote { name },
                    None => GitOp::Fetch,
                };
                self.start_git_op(op, effects);
            }
            Action::PromptRebase { onto } => self.prompt_rebase(onto.clone()),
            Action::RememberRebaseOptions(options) => {
                let body = options.to_remembered();
                self.remembered_rebase_options = Some(RebaseOptions::from_remembered(&body));
                if let Some(path) = self.rebase_options_path() {
                    crate::app::spawn_background_io("jbgit-opts-writer", move || {
                        let _ = std::fs::write(path, body);
                    });
                }
            }
            Action::OpenInteractiveRebaseFromDialog(options) => {
                let opened = self.open_interactive_rebase_onto(&options.onto);
                if opened {
                    self.sync_rebase_todo_preview(effects);
                } else {
                    self.start_git_op(
                        GitOp::Rebase {
                            options: options.clone(),
                        },
                        effects,
                    );
                }
            }
            Action::PromptUpdateProject => self.prompt_update_project(),
            Action::PromptUnshallow => self.prompt_unshallow(),
            Action::OpenRemotes => {
                self.modal_stack.retain(|l| {
                    !matches!(l, ModalLayer::ContextMenu { .. } | ModalLayer::Remotes(_))
                });
                self.blur_active_pane(false);
                let rs = crate::remotes_view::RemotesState::for_snapshot(self.snapshot());
                self.push_modal(ModalLayer::Remotes(rs));
            }
            Action::RemotesMove(delta) => crate::remotes_view::apply_selection(self, None, *delta),
            Action::RemotesSelect(idx) => {
                crate::remotes_view::apply_selection(self, Some(*idx), 0);
            }
            _ => return false,
        }
        true
    }

    fn resolve_push_dialog_target(
        snap: &jbgit_core::RepoSnapshot,
        branch: &str,
    ) -> (Vec<String>, usize, String, bool, Option<Oid>) {
        let is_detached = branch == "HEAD";
        let local = (!is_detached).then(|| snap.local_branch(branch)).flatten();
        let upstream = local.and_then(|l| l.upstream.clone());
        let remotes = snap.available_remotes();
        let split_up = upstream.as_deref().and_then(|u| snap.split_tracking(u));
        let preferred_remote = split_up
            .map(|(r, _)| r.to_string())
            .or_else(|| snap.default_remote());
        let remote_idx = preferred_remote
            .as_deref()
            .and_then(|p| remotes.iter().position(|r| r == p))
            .unwrap_or(0);
        let selected_remote = remotes.get(remote_idx).map(String::as_str).unwrap_or("");
        let refspec_target = (!is_detached)
            .then(|| snap.remote(selected_remote))
            .flatten()
            .and_then(|r| jbgit_core::resolve_push_refspec_target(branch, &r.push_refspecs));
        let remote_branch = if is_detached {
            String::new()
        } else {
            refspec_target
                .or_else(|| split_up.map(|(_, rb)| rb.to_string()))
                .unwrap_or_else(|| branch.to_string())
        };
        let set_upstream = !is_detached && upstream.is_none();
        let expected_remote_oid = (!selected_remote.is_empty() && !remote_branch.is_empty())
            .then(|| snap.remote_branch(selected_remote, &remote_branch))
            .flatten()
            .map(|r| r.target_oid);
        (
            remotes,
            remote_idx,
            remote_branch,
            set_upstream,
            expected_remote_oid,
        )
    }

    pub(crate) fn prompt_push_current_branch(&mut self, effects: &mut Vec<Effect>) {
        if self.head_switch_ops_running > 0 || self.awaiting_head_snapshot {
            self.pending_push_after_head_switch = true;
            return;
        }
        let Some(snap) = self.repo_snapshot.as_ref() else {
            self.status_notice = Some(self.i18n.t("toast.repo_not_loaded").to_string());
            return;
        };
        if let Some(branch) = snap.head_branch.clone() {
            self.prompt_push_with_mode(&branch, None, true, effects);
        } else if let Some(head_oid) = snap.head_oid {
            self.prompt_push_with_mode("HEAD", Some(head_oid), true, effects);
        } else {
            self.status_notice = Some(self.i18n.t("menu.log.detached_no_branch").to_string());
        }
    }

    pub(crate) fn prompt_push(
        &mut self,
        branch: &str,
        up_to: Option<Oid>,
        effects: &mut Vec<Effect>,
    ) {
        self.prompt_push_with_mode(branch, up_to, false, effects);
    }

    fn prompt_push_with_mode(
        &mut self,
        branch: &str,
        up_to: Option<Oid>,
        follow_head: bool,
        effects: &mut Vec<Effect>,
    ) {
        let Some(snap) = self.repo_snapshot.clone() else {
            return;
        };
        let is_detached = branch == "HEAD";
        let (remotes, remote_idx, remote_branch, set_upstream, expected_remote_oid) =
            Self::resolve_push_dialog_target(&snap, branch);
        let mut pd = PushDialogState::new(
            branch.to_string(),
            remotes,
            remote_idx,
            remote_branch,
            set_upstream,
            up_to,
            jbgit_core::DiffContext::from_lines(self.config.jbgit.diff.context_lines),
        );
        pd.follow_head = follow_head;
        pd.diff.whitespace = self.config.jbgit.diff.whitespace.to_core();
        pd.diff.soft_wrap = self.config.jbgit.diff.soft_wrap;
        pd.diff.side_by_side = self.config.jbgit.diff.side_by_side;
        pd.expected_remote_oid = expected_remote_oid;
        if is_detached && pd.remote_branch.is_empty() {
            pd.focus = crate::log_view::PushDialogFocus::Target;
        }
        let has_remote = !pd.remote().is_empty();
        if !has_remote {
            pd.loading = false;
        }
        let key = pd.outgoing_key();
        self.blur_active_pane(false);
        self.modal_stack.open_push_dialog(pd);
        if has_remote {
            effects.push(Effect::RequestOutgoing(key));
        }
    }

    /// Refreshes an open PushDialog from the latest repository snapshot:
    /// rebinds `follow_head` dialogs when `HEAD` changes, and syncs remotes /
    /// expected remote OIDs otherwise.
    pub(crate) fn sync_open_push_dialog_from_snapshot(&mut self, effects: &mut Vec<Effect>) {
        let Some(snap) = self.repo_snapshot.clone() else {
            return;
        };
        let avail = snap.available_remotes();
        let mut reload_key = None;
        let mut close_unborn = false;
        for layer in self.modal_stack.iter_mut() {
            if let ModalLayer::PushDialog(pd) = layer {
                if pd.follow_head {
                    let target = snap
                        .head_branch
                        .as_deref()
                        .map(|b| (b.to_string(), None))
                        .or_else(|| snap.head_oid.map(|oid| ("HEAD".to_string(), Some(oid))));
                    let Some((new_branch, new_up_to)) = target else {
                        close_unborn = true;
                        continue;
                    };
                    if pd.branch != new_branch || (new_branch == "HEAD" && pd.up_to != new_up_to) {
                        let (remotes, remote_idx, remote_branch, set_upstream, expected_remote_oid) =
                            Self::resolve_push_dialog_target(&snap, &new_branch);
                        pd.branch = new_branch;
                        pd.up_to = new_up_to;
                        pd.remotes = remotes;
                        pd.remote_idx = remote_idx;
                        pd.remote_branch = remote_branch;
                        pd.set_upstream = set_upstream;
                        pd.expected_remote_oid = expected_remote_oid;
                        pd.editing_target = false;
                        pd.target_draft.clear();
                        pd.target_selected_all = false;
                        pd.completion_selected = 0;
                        pd.picking_remote = false;
                        pd.error = None;
                        pd.outgoing = None;
                        pd.selected_commit = 0;
                        pd.commit_scroll.reset();
                        pd.selected_file = 0;
                        pd.file_scroll.reset();
                        pd.show_diff = false;
                        pd.details_requested = None;
                        pd.details_pending = None;
                        pd.diff.requested = None;
                        pd.diff.pending = None;
                        pd.diff.scroll.reset();
                        pd.focus = if pd.is_detached() && pd.remote_branch.is_empty() {
                            crate::log_view::PushDialogFocus::Target
                        } else {
                            crate::log_view::PushDialogFocus::Commits
                        };
                        let has_remote = !pd.remote().is_empty();
                        pd.loading = has_remote;
                        if has_remote {
                            reload_key = Some(pd.outgoing_key());
                        }
                        continue;
                    }
                }
                let was_empty = pd.remotes.is_empty();
                let prev_remote = pd.remote().to_string();
                if pd.remotes != avail {
                    pd.remotes = avail.clone();
                    pd.remote_idx = avail
                        .iter()
                        .position(|r| r == &prev_remote)
                        .or_else(|| {
                            snap.default_remote()
                                .and_then(|d| avail.iter().position(|r| r == &d))
                        })
                        .unwrap_or(0);
                    if was_empty && !pd.remote().is_empty() {
                        if !pd.is_detached()
                            && let Some(mapped) = snap.remote(pd.remote()).and_then(|r| {
                                jbgit_core::resolve_push_refspec_target(
                                    &pd.branch,
                                    &r.push_refspecs,
                                )
                            })
                        {
                            pd.remote_branch = mapped;
                        }
                        pd.expected_remote_oid = snap
                            .remote_branch(pd.remote(), &pd.remote_branch)
                            .map(|r| r.target_oid);
                        pd.loading = true;
                        pd.outgoing = None;
                        reload_key = Some(pd.outgoing_key());
                    }
                }
                if !pd.editing_target && !pd.remote().is_empty() && !pd.remote_branch.is_empty() {
                    pd.expected_remote_oid = snap
                        .remote_branch(pd.remote(), &pd.remote_branch)
                        .map(|r| r.target_oid);
                }
            }
        }
        if close_unborn {
            self.modal_stack.close_push_dialog();
            self.status_notice = Some(self.i18n.t("menu.log.detached_no_branch").to_string());
        } else if let Some(key) = reload_key {
            effects.push(Effect::RequestOutgoing(key));
        }
    }

    pub(crate) fn preload_remembered_options_from_dir(&mut self, common_dir: &std::path::Path) {
        if common_dir.as_os_str().is_empty() {
            return;
        }
        self.remembered_merge_options = Some(
            std::fs::read_to_string(common_dir.join("jbgit-merge-options"))
                .ok()
                .map(|t| MergeOptions::from_remembered(&t))
                .unwrap_or_default(),
        );
        self.remembered_pull_options = Some(
            std::fs::read_to_string(common_dir.join("jbgit-pull-options"))
                .ok()
                .map(|t| PullOptions::from_remembered(&t))
                .unwrap_or_default(),
        );
        self.remembered_rebase_options = Some(
            std::fs::read_to_string(common_dir.join("jbgit-rebase-options"))
                .ok()
                .map(|t| RebaseOptions::from_remembered(&t))
                .unwrap_or_default(),
        );
    }

    fn merge_options_path(&self) -> Option<std::path::PathBuf> {
        let snap = self.snapshot()?;
        (!snap.common_dir.as_os_str().is_empty())
            .then(|| snap.common_dir.join("jbgit-merge-options"))
    }

    fn load_merge_options(&self) -> MergeOptions {
        if let Some(opts) = &self.remembered_merge_options {
            return opts.clone();
        }
        #[cfg(test)]
        {
            self.merge_options_path()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| MergeOptions::from_remembered(&t))
                .unwrap_or_default()
        }
        #[cfg(not(test))]
        {
            MergeOptions::default()
        }
    }

    fn prompt_merge(&mut self, rev: &str) {
        if let Err(msg) = self.require_no_ongoing() {
            self.status_notice = Some(msg);
            return;
        }
        let snap = self.snapshot();
        let current = snap
            .and_then(|s| s.head_branch.clone())
            .unwrap_or_else(|| "HEAD".to_string());
        let count = snap.and_then(|s| {
            let target = s.resolve_revision(rev)?;
            let head = s.head_oid?;
            Some(s.count_exclusive(target, head))
        });
        let remembered = self.load_merge_options();
        self.blur_active_pane(false);
        self.push_dialog(Dialog::Merge(MergeDialog::new(
            rev, current, count, remembered,
        )));
    }

    fn pull_options_path(&self) -> Option<std::path::PathBuf> {
        let snap = self.snapshot()?;
        (!snap.common_dir.as_os_str().is_empty())
            .then(|| snap.common_dir.join("jbgit-pull-options"))
    }

    fn load_pull_options(&self) -> PullOptions {
        if let Some(opts) = &self.remembered_pull_options {
            return opts.clone();
        }
        #[cfg(test)]
        {
            self.pull_options_path()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| PullOptions::from_remembered(&t))
                .unwrap_or_default()
        }
        #[cfg(not(test))]
        {
            PullOptions::default()
        }
    }

    fn prompt_pull(&mut self) {
        if let Err(msg) = self.require_no_ongoing() {
            self.status_notice = Some(msg);
            return;
        }
        let Some(snap) = self.snapshot().cloned() else {
            self.status_notice = Some(self.i18n.t("toast.repo_not_loaded").to_string());
            return;
        };
        if snap.head_branch.is_none() {
            self.status_notice = Some(self.i18n.t("menu.log.detached_no_branch").to_string());
            return;
        }
        let remembered = self.load_pull_options();
        self.blur_active_pane(false);
        self.push_dialog(Dialog::Pull(PullDialog::from_snapshot(&snap, remembered)));
    }

    fn rebase_options_path(&self) -> Option<std::path::PathBuf> {
        let snap = self.snapshot()?;
        (!snap.common_dir.as_os_str().is_empty())
            .then(|| snap.common_dir.join("jbgit-rebase-options"))
    }

    fn load_rebase_options(&self) -> RebaseOptions {
        if let Some(opts) = &self.remembered_rebase_options {
            return opts.clone();
        }
        #[cfg(test)]
        {
            self.rebase_options_path()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| RebaseOptions::from_remembered(&t))
                .unwrap_or_default()
        }
        #[cfg(not(test))]
        {
            RebaseOptions::default()
        }
    }

    fn prompt_rebase(&mut self, onto: Option<String>) {
        if let Err(msg) = self.require_no_ongoing() {
            self.status_notice = Some(msg);
            return;
        }
        let Some(snap) = self.snapshot().cloned() else {
            self.status_notice = Some(self.i18n.t("toast.repo_not_loaded").to_string());
            return;
        };
        let remembered = self.load_rebase_options();
        let git_version = self.git_version;
        self.blur_active_pane(false);
        self.push_dialog(Dialog::Rebase(RebaseDialog::from_snapshot(
            &snap,
            onto,
            git_version,
            remembered,
        )));
    }

    /// Resolves `onto` in the current snapshot and opens `RebaseTodoDialog` for the
    /// linear first-parent commits in `onto..HEAD`. Returns `false` if no linear
    /// rewrite plan can be built (caller falls back to `GitOp::Rebase`).
    fn open_interactive_rebase_onto(&mut self, onto: &str) -> bool {
        let Some(snap) = self.snapshot().cloned() else {
            return false;
        };
        let Some(head_oid) = snap.head_oid else {
            return false;
        };
        let Some(onto_oid) = snap.resolve_revision(onto) else {
            return false;
        };
        if head_oid == onto_oid {
            return false;
        }
        // Walk first-parent chain from HEAD to find the direct child of `onto_oid`.
        let mut cur = head_oid;
        let mut oldest = None;
        for _ in 0..5000 {
            let Some(c) = snap.commit(&cur) else {
                break;
            };
            if c.parents.len() > 1 {
                return false;
            }
            if c.parents.first() == Some(&onto_oid) {
                oldest = Some(cur);
                break;
            }
            let Some(&parent) = c.parents.first() else {
                break;
            };
            cur = parent;
        }
        let Some(oldest_oid) = oldest else {
            return false;
        };
        match snap.plan_rewrite_typed(oldest_oid) {
            Ok(plan) => {
                self.push_dialog(Dialog::RebaseTodo(crate::dialogs::RebaseTodoDialog::new(
                    plan.base,
                    plan.entries,
                    plan.messages,
                )));
                true
            }
            Err(_) => false,
        }
    }

    /// Requests single-flight commit details and (when open) file diff for the
    /// active `RebaseTodoDialog` selection.
    pub(crate) fn sync_rebase_todo_preview(&mut self, effects: &mut Vec<Effect>) {
        let context = DiffContext::from_lines(self.config.jbgit.diff.context_lines);
        let Some(ModalLayer::Dialog(d)) = self.modal_stack.last_mut() else {
            return;
        };
        let Dialog::RebaseTodo(r) = d.as_mut() else {
            return;
        };
        let Some(details_key) = r.desired_details_key() else {
            return;
        };
        if !self.diff_caches.details.contains(&details_key) {
            if r.details_requested.as_ref() != Some(&details_key) {
                r.details_requested = Some(details_key.clone());
                effects.push(Effect::RequestCommitDetails {
                    slot: RequestSlotId::RebaseCommitDetails,
                    key: details_key,
                });
            }
            return;
        }
        let Some(bundle) = self.diff_caches.details.peek(&details_key) else {
            return;
        };
        if !bundle.changes.is_empty() {
            r.selected_file = r.selected_file.min(bundle.changes.len() - 1);
        } else {
            r.selected_file = 0;
        }
        let mut cached_for_syntax = None;
        if r.show_diff
            && let Some(change) = bundle.changes.get(r.selected_file)
        {
            let diff_key = FileDiffKey {
                details: details_key,
                path: change.path.clone(),
                old_path: change.old_path.clone(),
                context,
                whitespace: self.config.jbgit.diff.whitespace.to_core(),
            };
            if let Some(cached) = self.diff_caches.peek_diff(&diff_key) {
                if self.diff_caches.peek_syntax(&diff_key).is_none() {
                    cached_for_syntax = Some(std::sync::Arc::clone(cached));
                }
            } else if r.diff_requested.as_ref() != Some(&diff_key) {
                r.diff_requested = Some(diff_key.clone());
                effects.push(Effect::RequestFileDiff {
                    slot: RequestSlotId::RebaseFileDiff,
                    key: diff_key,
                });
            }
        }
        if let Some(diff) = cached_for_syntax {
            self.schedule_file_syntax(diff, effects);
        }
    }

    /// Moves the open Remotes modal's selection onto `name` once it appears.
    pub(super) fn select_remote_in_modal(&mut self, name: &str) {
        self.pending_remote_selection = Some(name.to_string());
        self.apply_pending_remote_selection();
    }

    /// Applies [`Self::select_remote_in_modal`] when the refreshed snapshot
    /// lists the remote (called after every snapshot load).
    pub(crate) fn apply_pending_remote_selection(&mut self) {
        let Some(name) = self.pending_remote_selection.clone() else {
            return;
        };
        let Some(idx) = self
            .snapshot()
            .and_then(|s| s.remotes.iter().position(|r| r.name == name))
        else {
            return;
        };
        self.pending_remote_selection = None;
        for layer in self.modal_stack.iter_mut() {
            if let ModalLayer::Remotes(rs) = layer {
                rs.selected = idx;
            }
        }
    }
}
