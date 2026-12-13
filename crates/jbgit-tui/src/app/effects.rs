use jbgit_core::RequestSlotId;
use jbgit_engine::{EngineBackend, TaskRequest};

use crate::session::SessionHost;

use super::{AppState, Effect};

pub fn execute_effects_with_host(
    effects: Vec<Effect>,
    state: &mut AppState,
    engine: Option<&dyn EngineBackend>,
    host: &mut dyn SessionHost,
) {
    for effect in effects {
        match effect {
            Effect::CopyToClipboard(text) => {
                host.copy_to_clipboard(&text);
            }
            Effect::ComputeContainingBranches(job) => {
                host.spawn_containing_branches(job, state);
            }
            Effect::RebuildLogGraph(job) => {
                host.spawn_rebuild_log_graph(job, state);
            }
            Effect::RequestSyntaxHighlight(mut job) => {
                job.palette = state.theme.syntax;
                host.spawn_syntax_highlight(job, state);
            }
            Effect::OpenExternalEditorMessage
            | Effect::OpenExternalEditorFile(_)
            | Effect::OpenExternalMergetool(_)
            | Effect::Quit => {}
            other => {
                let Some(handle) = engine else {
                    continue;
                };
                match other {
                    Effect::RefreshRepoAndStage => {
                        let show_ignored = state.stage_workbench.tree_opts().show_ignored;
                        let repo_e = handle.request_repo_snapshot();
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::RepoSnapshot, repo_e);
                        let stage_e = handle.request_stage_status(show_ignored);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::StageStatus, stage_e);
                    }
                    Effect::RefreshScope(scope) => {
                        let show_ignored = state.stage_workbench.tree_opts().show_ignored;
                        if scope.needs_graph_refresh() {
                            let repo_e = handle.request_repo_snapshot();
                            state
                                .request_slots
                                .note_dispatched(RequestSlotId::RepoSnapshot, repo_e);
                        }
                        if scope.needs_stage_refresh() {
                            let stage_e = handle.request_stage_status(show_ignored);
                            state
                                .request_slots
                                .note_dispatched(RequestSlotId::StageStatus, stage_e);
                        }
                    }
                    Effect::LoadMoreCommits => {
                        let repo_e = handle.request_load_more_commits();
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::RepoSnapshot, repo_e);
                    }
                    Effect::RequestCommitDetails { slot, key } => {
                        let epoch = handle.request_commit_details(slot, key);
                        state.request_slots.note_dispatched(slot, epoch);
                    }
                    Effect::RequestCommitSignatures(oids) => {
                        let epoch = handle.request_commit_signatures(oids);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::LogSignatures, epoch);
                    }
                    Effect::RequestCherryPicked(key) => {
                        let epoch = handle.request_cherry_picked(key);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::LogCherryPicked, epoch);
                    }
                    Effect::RequestReflog(key) => {
                        let epoch = handle.request_reflog(key);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::Reflog, epoch);
                    }
                    Effect::RequestFileDiff { slot, key } => {
                        let known_oids = state.diff_caches.known_oids_for(&key);
                        let epoch = handle.request_file_diff_with_oids(slot, key, known_oids);
                        state.request_slots.note_dispatched(slot, epoch);
                    }
                    Effect::RequestFileHistory(key) => {
                        let epoch = handle.request_file_history(key);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::FileHistoryList, epoch);
                    }
                    Effect::RequestBlame(key) => {
                        let epoch = handle.request_blame(key);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::Annotate, epoch);
                    }
                    Effect::CheckRemoteTag { remote, tag } => {
                        let epoch = handle.request_check_remote_tag(remote, tag);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::RemoteTagCheck, epoch);
                    }
                    Effect::RequestPatchCheck(key) => {
                        let epoch = handle.request_patch_check(key);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::PatchCheck, epoch);
                    }
                    Effect::RequestTree(key) => {
                        let epoch = handle.request_tree(key);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::TreeBrowser, epoch);
                    }
                    Effect::RequestTreeBlob { slot, key } => {
                        let epoch = handle.request_tree_blob(slot, key);
                        state.request_slots.note_dispatched(slot, epoch);
                    }
                    Effect::RequestTreeIndex(oid) => {
                        let epoch = handle.request_tree_index(oid);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::TreeIndex, epoch);
                    }
                    Effect::ExportTreeBlob { oid, path, dest } => {
                        handle.request_export_tree_blob(oid, path, dest);
                    }
                    Effect::RequestOutgoing(key) => {
                        let epoch = handle.request_outgoing(key);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::PushOutgoing, epoch);
                    }
                    Effect::RequestPathMatches(paths, snapshot) => {
                        let epoch = handle.request_path_matches(paths, snapshot);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::PathFilter, epoch);
                    }
                    Effect::RequestStageFileDiff(key) => {
                        let epoch = handle.request_stage_file_diff(key);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::StageFileDiff, epoch);
                    }
                    Effect::RequestAmendPreview => {
                        let epoch = handle.request_amend_preview();
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::AmendPreview, epoch);
                    }
                    Effect::RequestCommitPrecheck => {
                        let epoch = handle.request_commit_precheck();
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::CommitPrecheck, epoch);
                    }
                    Effect::ApplyStageBuffer {
                        path,
                        new_staged_bytes,
                        file_mode,
                        remove_from_index,
                    } => {
                        let _ = handle.dispatch(TaskRequest::ApplyStageBuffer {
                            path,
                            new_staged_bytes,
                            file_mode,
                            remove_from_index,
                        });
                    }
                    Effect::WriteWorktreeBuffer {
                        request_id,
                        path,
                        file_mode,
                        expected,
                        new_local_bytes,
                    } => {
                        let _ = handle.dispatch(TaskRequest::WriteWorktreeBuffer {
                            request_id,
                            path,
                            file_mode,
                            expected,
                            new_local_bytes,
                        });
                    }
                    Effect::StageTargets(targets) => {
                        let _ = handle.dispatch(TaskRequest::StageTargets { targets });
                    }
                    Effect::StageAllTracked => {
                        let _ = handle.dispatch(TaskRequest::StageAllTracked);
                    }
                    Effect::UnstageTargets(targets) => {
                        let _ = handle.dispatch(TaskRequest::UnstageTargets { targets });
                    }
                    Effect::DiscardTargets(targets) => {
                        let _ = handle.dispatch(TaskRequest::DiscardTargets { targets });
                    }
                    Effect::ExecuteCommit(request) => {
                        state.stage_workbench.set_commit_in_progress(true);
                        let id = state.next_cli_id;
                        state.next_cli_id += 1;
                        let _ = handle.dispatch(TaskRequest::ExecuteCommit { id, request });
                    }
                    Effect::UndoLastCommit => {
                        let _ = handle.dispatch(TaskRequest::UndoLastCommit);
                    }
                    Effect::LoadConflictDocument(path) => {
                        let epoch = handle.request_conflict_document(path);
                        state
                            .request_slots
                            .note_dispatched(RequestSlotId::ConflictDocument, epoch);
                    }
                    Effect::SaveConflictResolution {
                        path,
                        content,
                        stage,
                        delete,
                    } => {
                        let _ = handle.dispatch(TaskRequest::SaveConflictResolution {
                            path,
                            content,
                            stage,
                            delete,
                        });
                    }
                    Effect::RunCli {
                        args,
                        stdin_payload,
                        env,
                        is_read_only,
                        refresh_after,
                    } => {
                        let id = state.next_cli_id;
                        state.next_cli_id += 1;
                        let _ = handle.dispatch(TaskRequest::RunGitCli {
                            id,
                            args,
                            stdin_payload,
                            env,
                            is_read_only,
                            refresh_after,
                        });
                    }
                    Effect::GitOp(op) => {
                        state.git_ops_running += 1;
                        let _ = handle.dispatch(TaskRequest::RunGitOp { op });
                    }
                    Effect::CopyToClipboard(_)
                    | Effect::RequestSyntaxHighlight(_)
                    | Effect::ComputeContainingBranches(_)
                    | Effect::RebuildLogGraph(_)
                    | Effect::OpenExternalEditorMessage
                    | Effect::OpenExternalEditorFile(_)
                    | Effect::OpenExternalMergetool(_)
                    | Effect::Quit => unreachable!(),
                }
            }
        }
    }
}
