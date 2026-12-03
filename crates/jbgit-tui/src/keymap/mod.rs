//! Dynamic keymap parser, typed actions, sequence matcher, Which-Key completions,
//! and searchable/executable command-help builder.

pub mod actions;
pub mod catalog;
pub mod help;
pub(crate) mod resolve;

use std::fmt;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::config::keymap_config::KeyBindingConfig;

pub use actions::{
    check_scopes, execute_action, is_action_applicable, is_diff_focused, route_dynamic_key,
    route_editor_dynamic_key, scopes_for_context,
};
pub use help::{
    HelpRow, build_help_rows, first_help_entry, localized_action_desc, pending_completions,
    pending_prefix_display, resolve_help_selection, step_help_selection,
};

pub const KEY_CHORD_WINDOW: Duration = Duration::from_millis(1200);

/// Typed keymap action identifiers replacing raw string dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum KeyAction {
    Noop,
    Quit,
    Help,
    ContextMenu,
    Refresh,
    TabCommit,
    TabLog,
    TabBranches,
    TabStash,
    TabConsole,
    FocusNext,
    FocusPrev,
    ToggleBranchesPopup,
    ToggleBranchesPane,
    GitFetch,
    GitPull,
    GitPullDialog,
    GitRebaseDialog,
    GitPush,
    UpdateProject,
    ConfigureRemotes,
    SwitchRepository,
    CloneRepository,
    Worktrees,
    ResolveConflicts,
    UpdateSubmodules,
    Unshallow,
    LogLoadMore,
    BisectGood,
    BisectBad,
    BisectSkip,
    BisectReset,
    CycleGpgSign,
    Palette,
    ToggleGlyphMode,
    CycleGraphRenderer,
    GitStatusProbe,
    GotoRevision,
    CursorDown,
    CursorUp,
    GotoTop,
    GotoBottom,
    PageDownHalf,
    PageUpHalf,
    CompareOrDiff,
    CompareVersions,
    SwapCompareDirection,
    ToggleLogRowSelection,
    ToggleOnlyAffectedChanges,
    ToggleNoMerges,
    ToggleLinearBek,
    LogSpeedSearch,
    MaximizeCommitMessage,
    OpenReflog,
    CopyHash,
    CopyCommitMessage,
    CopyRowSummary,
    CopyFilePath,
    CopyFilePatch,
    CompareFileWithLocal,
    Checkout,
    NewBranch,
    ChooseParent,
    FocusFilter,
    FileHistory,
    Annotate,
    Uncommit,
    Reword,
    DropCommit,
    BranchSearch,
    ToggleFavorite,
    RenameBranch,
    DeleteBranch,
    NavigateBranch,
    FocusCommitMsg,
    ToggleStage,
    StageSelection,
    UnstageSelection,
    Commit,
    CommitAndPush,
    ToggleAmend,
    ToggleSignoff,
    CommitHistory,
    SelectAll,
    DiscardChanges,
    ToggleGroup,
    EditFile,
    ToggleVisual,
    RollbackSelection,
    UndoRollback,
    SwitchDiffSide,
    ThreeWayInspector,
    PrevHunk,
    NextHunk,
    PrevFile,
    NextFile,
    PrevCommit,
    NextCommit,
    ToggleSideBySide,
    CycleDiffContext,
    CycleDiffWhitespace,
    ToggleDiffSoftWrap,
    DiffScrollLeft,
    DiffScrollRight,
    DiffSearch,
    DiffSearchNext,
    DiffSearchPrev,
    CycleDiffDock,
    ZoomDiff,
    StashNew,
    StashApply,
    StashPop,
    StashDrop,
    StashBranch,
    StashClear,
    ApplyPatch,
    ApplyPatchClipboard,
    BrowseRevision,
    CollapseLinearBranch,
    ExpandLinearBranch,
    CollapseAllLinearBranches,
    ExpandAllLinearBranches,
    NavLogBack,
    NavLogForward,
    ToggleBranchCompareTreeDiff,
    ChangesExpandAll,
    ChangesCollapseAll,
    EditCommitMessageExternal,
    FilterBranch,
    FilterUser,
    FilterDate,
    FilterPaths,
    ClearLogFilters,
    OpenPresentationMenu,
    ToggleHooks,
    ToggleAllowEmpty,
    ToggleAuthor,
    UndoLastCommit,
    ToggleStageRowSelection,
    ToggleBranchRowSelection,
    ResizePaneLeft,
    ResizePaneRight,
    ResizePaneUp,
    ResizePaneDown,
    ResetPaneLayout,
    StashAllChanges,
    ToggleCommitDiff,
    OngoingContinue,
    OngoingSkip,
    OngoingAbort,
    // ── Workspace structural & global ──
    ForceQuit,
    NotificationActivate,
    NotificationDismiss,
    Confirm,
    Cancel,
    PageDown,
    PageUp,
    NavLeft,
    NavRight,
    ExtendSelectionDown,
    ExtendSelectionUp,
    CursorDownOnly,
    CursorUpOnly,
    DiffScrollLeftFast,
    DiffScrollRightFast,
    GotoSecondParent,
    DiffPageDown,
    // ── Shared text input primitives (`[text_input]`) ──
    TextConfirm,
    TextCancel,
    TextSubmit,
    TextNewline,
    TextBackspace,
    TextDelete,
    TextDeleteWord,
    TextClearLine,
    TextSelectAll,
    TextUndo,
    TextRedo,
    TextReformat,
    TextComplete,
    TextMoveLeft,
    TextMoveRight,
    TextMoveUp,
    TextMoveDown,
    TextMoveHome,
    TextMoveEnd,
    TextToggleMask,
    // ── Filter bar & speed search (`[filter_bar]`) ──
    FilterToggleRegex,
    FilterToggleCase,
    FilterBarBlur,
    FilterBarClear,
    SpeedSearchNext,
    SpeedSearchPrev,
    // ── Shared modal base (`[modal]`) ──
    ModalClose,
    ModalToggle,
    ModalActionAlt,
    ScrollPreviewDown,
    ScrollPreviewUp,
    // ── File History (`[file_history]`) ──
    FhToggleMarkAnchor,
    FhCycleBranchScope,
    FhLoadMore,
    FhToggleDetails,
    FhToggleAffected,
    FhViewRepoVersion,
    FhGetVersion,
    FhToggleFollow,
    // ── Annotate (`[annotate]`) ──
    AnnotateGotoLine,
    AnnotateNavBack,
    AnnotateSelectionHistory,
    AnnotatePreviousRev,
    AnnotateThisRev,
    AnnotateToggleDiff,
    AnnotateToggleDetails,
    AnnotateIgnoreWhitespace,
    AnnotateDetectMoves,
    AnnotateToggleDateMode,
    AnnotateCycleColorMode,
    // ── Reflog (`[reflog]`) ──
    ReflogCherryPick,
    ReflogReset,
    ReflogLoadMore,
    ReflogJumpInLog,
    // ── Tree Browser (`[tree_browser]`) ──
    TreeSearch,
    TreeGetVersion,
    TreeCopyContent,
    TreeExport,
    // ── Apply Patch (`[apply_patch]`) ──
    PatchApply,
    PatchTogglePreview,
    PatchToggleReverse,
    PatchStripInc,
    PatchStripDec,
    PatchEditDir,
    PatchCycleMode,
    PatchModeWorkingTree,
    PatchModeIndex,
    PatchModeThreeWay,
    // ── Conflict Merge & Queue (`[conflict]`) ──
    ConflictSaveStage,
    ConflictNextBlock,
    ConflictPrevBlock,
    ConflictAutoResolve,
    ConflictToggleBase,
    ConflictChooseOurs,
    ConflictChooseTheirs,
    ConflictChooseBoth,
    ConflictChooseNeither,
    ConflictChooseUnresolved,
    ConflictInlineEdit,
    ConflictAcceptAllOurs,
    ConflictAcceptAllTheirs,
    ConflictMergetool,
    ConflictExternalMergetool,
    ConflictRevertResolved,
    // ── Branches Popup / Cleanup / Worktrees / Remotes / RepoSwitcher / PushDialog ──
    BranchesPopupFetch,
    BranchesPopupSettings,
    BranchCleanupCycleBase,
    BranchCleanupDelete,
    WorktreeNew,
    WorktreeToggleLock,
    WorktreeRemove,
    WorktreePrune,
    RemoteAdd,
    RemoteRename,
    RemoteEditUrl,
    RemoteEditPushUrl,
    RemoteRemove,
    RepoOpenPath,
    RepoForgetRecent,
    PushEditTarget,
    PushCycleRemote,
    PushDefineRemote,
    PushCycleTags,
    PushCycleForce,
    PushToggleUpstream,
    PushToggleNoVerify,
    PushToggleDiff,
    PushConfirm,
    // ── Welcome / Menu / Dialogs ──
    WelcomeInit,
    WelcomeClone,
    WelcomeOpen,
    MenuDeleteShortcut,
    DialogToggleSecondary,
    DialogFetch,
    DialogConfirmYes,
    DialogConfirmNo,
    DialogOptCheckout,
    DialogOptOverwrite,
    DialogOptTrack,
    DialogOptUntracked,
    DialogOptKeepIndex,
    DialogPatchToFile,
    DialogPatchToClipboard,
    DialogPatchReverse,
    RebaseMoveUp,
    RebaseMoveDown,
    RebaseToggleNoVerify,
    RebaseToggleDiff,
    RebaseCycleAction,
    RebasePick,
    RebaseReword,
    RebaseEdit,
    RebaseSquash,
    RebaseFixup,
    RebaseDrop,
    Unknown(String),
}

impl KeyAction {
    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "noop" => Self::Noop,
            "quit" => Self::Quit,
            "help" => Self::Help,
            "context_menu" => Self::ContextMenu,
            "refresh" => Self::Refresh,
            "tab_commit" => Self::TabCommit,
            "tab_log" => Self::TabLog,
            "tab_branches" => Self::TabBranches,
            "tab_stash" => Self::TabStash,
            "tab_console" => Self::TabConsole,
            "focus_next" => Self::FocusNext,
            "focus_prev" => Self::FocusPrev,
            "toggle_branches_popup" => Self::ToggleBranchesPopup,
            "toggle_branches_pane" => Self::ToggleBranchesPane,
            "git_fetch" => Self::GitFetch,
            "git_pull" => Self::GitPull,
            "git_pull_dialog" => Self::GitPullDialog,
            "git_rebase_dialog" => Self::GitRebaseDialog,
            "git_push" => Self::GitPush,
            "update_project" => Self::UpdateProject,
            "configure_remotes" => Self::ConfigureRemotes,
            "switch_repository" => Self::SwitchRepository,
            "clone_repository" => Self::CloneRepository,
            "worktrees" => Self::Worktrees,
            "resolve_conflicts" => Self::ResolveConflicts,
            "update_submodules" => Self::UpdateSubmodules,
            "unshallow" => Self::Unshallow,
            "log_load_more" => Self::LogLoadMore,
            "bisect_good" => Self::BisectGood,
            "bisect_bad" => Self::BisectBad,
            "bisect_skip" => Self::BisectSkip,
            "bisect_reset" => Self::BisectReset,
            "cycle_gpg_sign" => Self::CycleGpgSign,
            "apply_patch" => Self::ApplyPatch,
            "apply_patch_clipboard" => Self::ApplyPatchClipboard,
            "browse_revision" => Self::BrowseRevision,
            "collapse_linear_branch" => Self::CollapseLinearBranch,
            "expand_linear_branch" => Self::ExpandLinearBranch,
            "collapse_all_linear_branches" => Self::CollapseAllLinearBranches,
            "expand_all_linear_branches" => Self::ExpandAllLinearBranches,
            "nav_log_back" => Self::NavLogBack,
            "nav_log_forward" => Self::NavLogForward,
            "toggle_branch_compare_tree_diff" => Self::ToggleBranchCompareTreeDiff,
            "changes_expand_all" => Self::ChangesExpandAll,
            "changes_collapse_all" => Self::ChangesCollapseAll,
            "edit_commit_message_external" => Self::EditCommitMessageExternal,
            "palette" => Self::Palette,
            "toggle_glyph_mode" => Self::ToggleGlyphMode,
            "cycle_graph_renderer" => Self::CycleGraphRenderer,
            "git_status_probe" => Self::GitStatusProbe,
            "goto_revision" => Self::GotoRevision,
            "cursor_down" => Self::CursorDown,
            "cursor_up" => Self::CursorUp,
            "goto_top" => Self::GotoTop,
            "goto_bottom" => Self::GotoBottom,
            "page_down_half" => Self::PageDownHalf,
            "page_up_half" => Self::PageUpHalf,
            "compare_or_diff" => Self::CompareOrDiff,
            "compare_versions" => Self::CompareVersions,
            "swap_compare_direction" => Self::SwapCompareDirection,
            "toggle_log_row_selection" => Self::ToggleLogRowSelection,
            "toggle_only_affected_changes" => Self::ToggleOnlyAffectedChanges,
            "toggle_no_merges" => Self::ToggleNoMerges,
            "toggle_linear_bek" => Self::ToggleLinearBek,
            "log_speed_search" => Self::LogSpeedSearch,
            "maximize_commit_message" => Self::MaximizeCommitMessage,
            "open_reflog" => Self::OpenReflog,
            "copy_hash" => Self::CopyHash,
            "copy_commit_message" => Self::CopyCommitMessage,
            "copy_row_summary" => Self::CopyRowSummary,
            "copy_file_path" => Self::CopyFilePath,
            "copy_file_patch" => Self::CopyFilePatch,
            "compare_file_with_local" => Self::CompareFileWithLocal,
            "checkout" => Self::Checkout,
            "new_branch" => Self::NewBranch,
            "choose_parent" => Self::ChooseParent,
            "focus_filter" => Self::FocusFilter,
            "file_history" => Self::FileHistory,
            "annotate" => Self::Annotate,
            "uncommit" => Self::Uncommit,
            "reword" => Self::Reword,
            "drop_commit" => Self::DropCommit,
            "branch_search" => Self::BranchSearch,
            "toggle_favorite" => Self::ToggleFavorite,
            "rename_branch" => Self::RenameBranch,
            "delete_branch" => Self::DeleteBranch,
            "navigate_branch" => Self::NavigateBranch,
            "focus_commit_msg" => Self::FocusCommitMsg,
            "toggle_stage" => Self::ToggleStage,
            "stage_selection" => Self::StageSelection,
            "unstage_selection" => Self::UnstageSelection,
            "commit" => Self::Commit,
            "commit_and_push" => Self::CommitAndPush,
            "toggle_amend" => Self::ToggleAmend,
            "toggle_signoff" => Self::ToggleSignoff,
            "commit_history" => Self::CommitHistory,
            "select_all" => Self::SelectAll,
            "discard_changes" => Self::DiscardChanges,
            "toggle_group" => Self::ToggleGroup,
            "edit_file" => Self::EditFile,
            "toggle_visual" => Self::ToggleVisual,
            "rollback_selection" => Self::RollbackSelection,
            "undo_rollback" => Self::UndoRollback,
            "switch_diff_side" => Self::SwitchDiffSide,
            "three_way_inspector" => Self::ThreeWayInspector,
            "prev_hunk" => Self::PrevHunk,
            "next_hunk" => Self::NextHunk,
            "prev_file" => Self::PrevFile,
            "next_file" => Self::NextFile,
            "prev_commit" => Self::PrevCommit,
            "next_commit" => Self::NextCommit,
            "toggle_side_by_side" => Self::ToggleSideBySide,
            "cycle_diff_context" => Self::CycleDiffContext,
            "cycle_diff_whitespace" => Self::CycleDiffWhitespace,
            "toggle_diff_soft_wrap" => Self::ToggleDiffSoftWrap,
            "diff_scroll_left" => Self::DiffScrollLeft,
            "diff_scroll_right" => Self::DiffScrollRight,
            "diff_search" => Self::DiffSearch,
            "diff_search_next" => Self::DiffSearchNext,
            "diff_search_prev" => Self::DiffSearchPrev,
            "cycle_diff_dock" => Self::CycleDiffDock,
            "zoom_diff" => Self::ZoomDiff,
            "stash_new" => Self::StashNew,
            "stash_apply" => Self::StashApply,
            "stash_pop" => Self::StashPop,
            "stash_drop" => Self::StashDrop,
            "stash_branch" => Self::StashBranch,
            "stash_clear" => Self::StashClear,
            "filter_branch" => Self::FilterBranch,
            "filter_user" => Self::FilterUser,
            "filter_date" => Self::FilterDate,
            "filter_paths" => Self::FilterPaths,
            "clear_log_filters" => Self::ClearLogFilters,
            "open_presentation_menu" => Self::OpenPresentationMenu,
            "toggle_hooks" => Self::ToggleHooks,
            "toggle_allow_empty" => Self::ToggleAllowEmpty,
            "toggle_author" => Self::ToggleAuthor,
            "undo_last_commit" => Self::UndoLastCommit,
            "toggle_stage_row_selection" => Self::ToggleStageRowSelection,
            "toggle_branch_row_selection" => Self::ToggleBranchRowSelection,
            "resize_pane_left" => Self::ResizePaneLeft,
            "resize_pane_right" => Self::ResizePaneRight,
            "resize_pane_up" => Self::ResizePaneUp,
            "resize_pane_down" => Self::ResizePaneDown,
            "reset_pane_layout" => Self::ResetPaneLayout,
            "stash_all_changes" => Self::StashAllChanges,
            "toggle_commit_diff" => Self::ToggleCommitDiff,
            "ongoing_continue" => Self::OngoingContinue,
            "ongoing_skip" => Self::OngoingSkip,
            "ongoing_abort" => Self::OngoingAbort,
            "force_quit" => Self::ForceQuit,
            "notification_activate" => Self::NotificationActivate,
            "notification_dismiss" => Self::NotificationDismiss,
            "confirm" => Self::Confirm,
            "cancel" => Self::Cancel,
            "page_down" => Self::PageDown,
            "page_up" => Self::PageUp,
            "nav_left" => Self::NavLeft,
            "nav_right" => Self::NavRight,
            "extend_selection_down" => Self::ExtendSelectionDown,
            "extend_selection_up" => Self::ExtendSelectionUp,
            "cursor_down_only" => Self::CursorDownOnly,
            "cursor_up_only" => Self::CursorUpOnly,
            "diff_scroll_left_fast" => Self::DiffScrollLeftFast,
            "diff_scroll_right_fast" => Self::DiffScrollRightFast,
            "goto_second_parent" => Self::GotoSecondParent,
            "diff_page_down" => Self::DiffPageDown,
            "text_confirm" => Self::TextConfirm,
            "text_cancel" => Self::TextCancel,
            "text_submit" => Self::TextSubmit,
            "text_newline" => Self::TextNewline,
            "text_backspace" => Self::TextBackspace,
            "text_delete" => Self::TextDelete,
            "text_delete_word" => Self::TextDeleteWord,
            "text_clear_line" => Self::TextClearLine,
            "text_select_all" => Self::TextSelectAll,
            "text_undo" => Self::TextUndo,
            "text_redo" => Self::TextRedo,
            "text_reformat" => Self::TextReformat,
            "text_complete" => Self::TextComplete,
            "text_move_left" => Self::TextMoveLeft,
            "text_move_right" => Self::TextMoveRight,
            "text_move_up" => Self::TextMoveUp,
            "text_move_down" => Self::TextMoveDown,
            "text_move_home" => Self::TextMoveHome,
            "text_move_end" => Self::TextMoveEnd,
            "text_toggle_mask" => Self::TextToggleMask,
            "filter_toggle_regex" => Self::FilterToggleRegex,
            "filter_toggle_case" => Self::FilterToggleCase,
            "filter_bar_blur" => Self::FilterBarBlur,
            "filter_bar_clear" => Self::FilterBarClear,
            "speed_search_next" => Self::SpeedSearchNext,
            "speed_search_prev" => Self::SpeedSearchPrev,
            "modal_close" => Self::ModalClose,
            "modal_toggle" => Self::ModalToggle,
            "modal_action_alt" => Self::ModalActionAlt,
            "scroll_preview_down" => Self::ScrollPreviewDown,
            "scroll_preview_up" => Self::ScrollPreviewUp,
            "fh_toggle_mark_anchor" => Self::FhToggleMarkAnchor,
            "fh_cycle_branch_scope" => Self::FhCycleBranchScope,
            "fh_load_more" => Self::FhLoadMore,
            "fh_toggle_details" => Self::FhToggleDetails,
            "fh_toggle_affected" => Self::FhToggleAffected,
            "fh_view_repo_version" => Self::FhViewRepoVersion,
            "fh_get_version" => Self::FhGetVersion,
            "fh_toggle_follow" => Self::FhToggleFollow,
            "annotate_goto_line" => Self::AnnotateGotoLine,
            "annotate_nav_back" => Self::AnnotateNavBack,
            "annotate_selection_history" => Self::AnnotateSelectionHistory,
            "annotate_previous_rev" => Self::AnnotatePreviousRev,
            "annotate_this_rev" => Self::AnnotateThisRev,
            "annotate_toggle_diff" => Self::AnnotateToggleDiff,
            "annotate_toggle_details" => Self::AnnotateToggleDetails,
            "annotate_ignore_whitespace" => Self::AnnotateIgnoreWhitespace,
            "annotate_detect_moves" => Self::AnnotateDetectMoves,
            "annotate_toggle_date_mode" => Self::AnnotateToggleDateMode,
            "annotate_cycle_color_mode" => Self::AnnotateCycleColorMode,
            "reflog_cherry_pick" => Self::ReflogCherryPick,
            "reflog_reset" => Self::ReflogReset,
            "reflog_load_more" => Self::ReflogLoadMore,
            "reflog_jump_in_log" => Self::ReflogJumpInLog,
            "tree_search" => Self::TreeSearch,
            "tree_get_version" => Self::TreeGetVersion,
            "tree_copy_content" => Self::TreeCopyContent,
            "tree_export" => Self::TreeExport,
            "patch_apply" => Self::PatchApply,
            "patch_toggle_preview" => Self::PatchTogglePreview,
            "patch_toggle_reverse" => Self::PatchToggleReverse,
            "patch_strip_inc" => Self::PatchStripInc,
            "patch_strip_dec" => Self::PatchStripDec,
            "patch_edit_dir" => Self::PatchEditDir,
            "patch_cycle_mode" => Self::PatchCycleMode,
            "patch_mode_working_tree" => Self::PatchModeWorkingTree,
            "patch_mode_index" => Self::PatchModeIndex,
            "patch_mode_three_way" => Self::PatchModeThreeWay,
            "conflict_save_stage" => Self::ConflictSaveStage,
            "conflict_next_block" => Self::ConflictNextBlock,
            "conflict_prev_block" => Self::ConflictPrevBlock,
            "conflict_auto_resolve" => Self::ConflictAutoResolve,
            "conflict_toggle_base" => Self::ConflictToggleBase,
            "conflict_choose_ours" => Self::ConflictChooseOurs,
            "conflict_choose_theirs" => Self::ConflictChooseTheirs,
            "conflict_choose_both" => Self::ConflictChooseBoth,
            "conflict_choose_neither" => Self::ConflictChooseNeither,
            "conflict_choose_unresolved" => Self::ConflictChooseUnresolved,
            "conflict_inline_edit" => Self::ConflictInlineEdit,
            "conflict_accept_all_ours" => Self::ConflictAcceptAllOurs,
            "conflict_accept_all_theirs" => Self::ConflictAcceptAllTheirs,
            "conflict_mergetool" => Self::ConflictMergetool,
            "conflict_external_mergetool" => Self::ConflictExternalMergetool,
            "conflict_revert_resolved" => Self::ConflictRevertResolved,
            "branches_popup_fetch" => Self::BranchesPopupFetch,
            "branches_popup_settings" => Self::BranchesPopupSettings,
            "branch_cleanup_cycle_base" => Self::BranchCleanupCycleBase,
            "branch_cleanup_delete" => Self::BranchCleanupDelete,
            "worktree_new" => Self::WorktreeNew,
            "worktree_toggle_lock" => Self::WorktreeToggleLock,
            "worktree_remove" => Self::WorktreeRemove,
            "worktree_prune" => Self::WorktreePrune,
            "remote_add" => Self::RemoteAdd,
            "remote_rename" => Self::RemoteRename,
            "remote_edit_url" => Self::RemoteEditUrl,
            "remote_edit_push_url" => Self::RemoteEditPushUrl,
            "remote_remove" => Self::RemoteRemove,
            "repo_open_path" => Self::RepoOpenPath,
            "repo_forget_recent" => Self::RepoForgetRecent,
            "push_edit_target" => Self::PushEditTarget,
            "push_cycle_remote" => Self::PushCycleRemote,
            "push_define_remote" => Self::PushDefineRemote,
            "push_cycle_tags" => Self::PushCycleTags,
            "push_cycle_force" => Self::PushCycleForce,
            "push_toggle_upstream" => Self::PushToggleUpstream,
            "push_toggle_no_verify" => Self::PushToggleNoVerify,
            "push_toggle_diff" => Self::PushToggleDiff,
            "push_confirm" => Self::PushConfirm,
            "welcome_init" => Self::WelcomeInit,
            "welcome_clone" => Self::WelcomeClone,
            "welcome_open" => Self::WelcomeOpen,
            "menu_delete_shortcut" => Self::MenuDeleteShortcut,
            "dialog_toggle_secondary" => Self::DialogToggleSecondary,
            "dialog_fetch" => Self::DialogFetch,
            "dialog_confirm_yes" => Self::DialogConfirmYes,
            "dialog_confirm_no" => Self::DialogConfirmNo,
            "dialog_opt_checkout" => Self::DialogOptCheckout,
            "dialog_opt_overwrite" => Self::DialogOptOverwrite,
            "dialog_opt_track" => Self::DialogOptTrack,
            "dialog_opt_untracked" => Self::DialogOptUntracked,
            "dialog_opt_keep_index" => Self::DialogOptKeepIndex,
            "dialog_patch_to_file" => Self::DialogPatchToFile,
            "dialog_patch_to_clipboard" => Self::DialogPatchToClipboard,
            "dialog_patch_reverse" => Self::DialogPatchReverse,
            "rebase_move_up" => Self::RebaseMoveUp,
            "rebase_move_down" => Self::RebaseMoveDown,
            "rebase_toggle_no_verify" => Self::RebaseToggleNoVerify,
            "rebase_toggle_diff" => Self::RebaseToggleDiff,
            "rebase_cycle_action" => Self::RebaseCycleAction,
            "rebase_pick" => Self::RebasePick,
            "rebase_reword" => Self::RebaseReword,
            "rebase_edit" => Self::RebaseEdit,
            "rebase_squash" => Self::RebaseSquash,
            "rebase_fixup" => Self::RebaseFixup,
            "rebase_drop" => Self::RebaseDrop,
            other => Self::Unknown(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Noop => "noop",
            Self::Quit => "quit",
            Self::Help => "help",
            Self::ContextMenu => "context_menu",
            Self::Refresh => "refresh",
            Self::TabCommit => "tab_commit",
            Self::TabLog => "tab_log",
            Self::TabBranches => "tab_branches",
            Self::TabStash => "tab_stash",
            Self::TabConsole => "tab_console",
            Self::FocusNext => "focus_next",
            Self::FocusPrev => "focus_prev",
            Self::ToggleBranchesPopup => "toggle_branches_popup",
            Self::ToggleBranchesPane => "toggle_branches_pane",
            Self::GitFetch => "git_fetch",
            Self::GitPull => "git_pull",
            Self::GitPullDialog => "git_pull_dialog",
            Self::GitRebaseDialog => "git_rebase_dialog",
            Self::GitPush => "git_push",
            Self::UpdateProject => "update_project",
            Self::ConfigureRemotes => "configure_remotes",
            Self::SwitchRepository => "switch_repository",
            Self::CloneRepository => "clone_repository",
            Self::Worktrees => "worktrees",
            Self::ResolveConflicts => "resolve_conflicts",
            Self::UpdateSubmodules => "update_submodules",
            Self::Unshallow => "unshallow",
            Self::LogLoadMore => "log_load_more",
            Self::BisectGood => "bisect_good",
            Self::BisectBad => "bisect_bad",
            Self::BisectSkip => "bisect_skip",
            Self::BisectReset => "bisect_reset",
            Self::CycleGpgSign => "cycle_gpg_sign",
            Self::ApplyPatch => "apply_patch",
            Self::ApplyPatchClipboard => "apply_patch_clipboard",
            Self::BrowseRevision => "browse_revision",
            Self::CollapseLinearBranch => "collapse_linear_branch",
            Self::ExpandLinearBranch => "expand_linear_branch",
            Self::CollapseAllLinearBranches => "collapse_all_linear_branches",
            Self::ExpandAllLinearBranches => "expand_all_linear_branches",
            Self::NavLogBack => "nav_log_back",
            Self::NavLogForward => "nav_log_forward",
            Self::ToggleBranchCompareTreeDiff => "toggle_branch_compare_tree_diff",
            Self::ChangesExpandAll => "changes_expand_all",
            Self::ChangesCollapseAll => "changes_collapse_all",
            Self::EditCommitMessageExternal => "edit_commit_message_external",
            Self::Palette => "palette",
            Self::ToggleGlyphMode => "toggle_glyph_mode",
            Self::CycleGraphRenderer => "cycle_graph_renderer",
            Self::GitStatusProbe => "git_status_probe",
            Self::GotoRevision => "goto_revision",
            Self::CursorDown => "cursor_down",
            Self::CursorUp => "cursor_up",
            Self::GotoTop => "goto_top",
            Self::GotoBottom => "goto_bottom",
            Self::PageDownHalf => "page_down_half",
            Self::PageUpHalf => "page_up_half",
            Self::CompareOrDiff => "compare_or_diff",
            Self::CompareVersions => "compare_versions",
            Self::SwapCompareDirection => "swap_compare_direction",
            Self::ToggleLogRowSelection => "toggle_log_row_selection",
            Self::ToggleOnlyAffectedChanges => "toggle_only_affected_changes",
            Self::ToggleNoMerges => "toggle_no_merges",
            Self::ToggleLinearBek => "toggle_linear_bek",
            Self::LogSpeedSearch => "log_speed_search",
            Self::MaximizeCommitMessage => "maximize_commit_message",
            Self::OpenReflog => "open_reflog",
            Self::CopyHash => "copy_hash",
            Self::CopyCommitMessage => "copy_commit_message",
            Self::CopyRowSummary => "copy_row_summary",
            Self::CopyFilePath => "copy_file_path",
            Self::CopyFilePatch => "copy_file_patch",
            Self::CompareFileWithLocal => "compare_file_with_local",
            Self::Checkout => "checkout",
            Self::NewBranch => "new_branch",
            Self::ChooseParent => "choose_parent",
            Self::FocusFilter => "focus_filter",
            Self::FileHistory => "file_history",
            Self::Annotate => "annotate",
            Self::Uncommit => "uncommit",
            Self::Reword => "reword",
            Self::DropCommit => "drop_commit",
            Self::BranchSearch => "branch_search",
            Self::ToggleFavorite => "toggle_favorite",
            Self::RenameBranch => "rename_branch",
            Self::DeleteBranch => "delete_branch",
            Self::NavigateBranch => "navigate_branch",
            Self::FocusCommitMsg => "focus_commit_msg",
            Self::ToggleStage => "toggle_stage",
            Self::StageSelection => "stage_selection",
            Self::UnstageSelection => "unstage_selection",
            Self::Commit => "commit",
            Self::CommitAndPush => "commit_and_push",
            Self::ToggleAmend => "toggle_amend",
            Self::ToggleSignoff => "toggle_signoff",
            Self::CommitHistory => "commit_history",
            Self::SelectAll => "select_all",
            Self::DiscardChanges => "discard_changes",
            Self::ToggleGroup => "toggle_group",
            Self::EditFile => "edit_file",
            Self::ToggleVisual => "toggle_visual",
            Self::RollbackSelection => "rollback_selection",
            Self::UndoRollback => "undo_rollback",
            Self::SwitchDiffSide => "switch_diff_side",
            Self::ThreeWayInspector => "three_way_inspector",
            Self::PrevHunk => "prev_hunk",
            Self::NextHunk => "next_hunk",
            Self::PrevFile => "prev_file",
            Self::NextFile => "next_file",
            Self::PrevCommit => "prev_commit",
            Self::NextCommit => "next_commit",
            Self::ToggleSideBySide => "toggle_side_by_side",
            Self::CycleDiffContext => "cycle_diff_context",
            Self::CycleDiffWhitespace => "cycle_diff_whitespace",
            Self::ToggleDiffSoftWrap => "toggle_diff_soft_wrap",
            Self::DiffScrollLeft => "diff_scroll_left",
            Self::DiffScrollRight => "diff_scroll_right",
            Self::DiffSearch => "diff_search",
            Self::DiffSearchNext => "diff_search_next",
            Self::DiffSearchPrev => "diff_search_prev",
            Self::CycleDiffDock => "cycle_diff_dock",
            Self::ZoomDiff => "zoom_diff",
            Self::StashNew => "stash_new",
            Self::StashApply => "stash_apply",
            Self::StashPop => "stash_pop",
            Self::StashDrop => "stash_drop",
            Self::StashBranch => "stash_branch",
            Self::StashClear => "stash_clear",
            Self::FilterBranch => "filter_branch",
            Self::FilterUser => "filter_user",
            Self::FilterDate => "filter_date",
            Self::FilterPaths => "filter_paths",
            Self::ClearLogFilters => "clear_log_filters",
            Self::OpenPresentationMenu => "open_presentation_menu",
            Self::ToggleHooks => "toggle_hooks",
            Self::ToggleAllowEmpty => "toggle_allow_empty",
            Self::ToggleAuthor => "toggle_author",
            Self::UndoLastCommit => "undo_last_commit",
            Self::ToggleStageRowSelection => "toggle_stage_row_selection",
            Self::ToggleBranchRowSelection => "toggle_branch_row_selection",
            Self::ResizePaneLeft => "resize_pane_left",
            Self::ResizePaneRight => "resize_pane_right",
            Self::ResizePaneUp => "resize_pane_up",
            Self::ResizePaneDown => "resize_pane_down",
            Self::ResetPaneLayout => "reset_pane_layout",
            Self::StashAllChanges => "stash_all_changes",
            Self::ToggleCommitDiff => "toggle_commit_diff",
            Self::OngoingContinue => "ongoing_continue",
            Self::OngoingSkip => "ongoing_skip",
            Self::OngoingAbort => "ongoing_abort",
            Self::ForceQuit => "force_quit",
            Self::NotificationActivate => "notification_activate",
            Self::NotificationDismiss => "notification_dismiss",
            Self::Confirm => "confirm",
            Self::Cancel => "cancel",
            Self::PageDown => "page_down",
            Self::PageUp => "page_up",
            Self::NavLeft => "nav_left",
            Self::NavRight => "nav_right",
            Self::ExtendSelectionDown => "extend_selection_down",
            Self::ExtendSelectionUp => "extend_selection_up",
            Self::CursorDownOnly => "cursor_down_only",
            Self::CursorUpOnly => "cursor_up_only",
            Self::DiffScrollLeftFast => "diff_scroll_left_fast",
            Self::DiffScrollRightFast => "diff_scroll_right_fast",
            Self::GotoSecondParent => "goto_second_parent",
            Self::DiffPageDown => "diff_page_down",
            Self::TextConfirm => "text_confirm",
            Self::TextCancel => "text_cancel",
            Self::TextSubmit => "text_submit",
            Self::TextNewline => "text_newline",
            Self::TextBackspace => "text_backspace",
            Self::TextDelete => "text_delete",
            Self::TextDeleteWord => "text_delete_word",
            Self::TextClearLine => "text_clear_line",
            Self::TextSelectAll => "text_select_all",
            Self::TextUndo => "text_undo",
            Self::TextRedo => "text_redo",
            Self::TextReformat => "text_reformat",
            Self::TextComplete => "text_complete",
            Self::TextMoveLeft => "text_move_left",
            Self::TextMoveRight => "text_move_right",
            Self::TextMoveUp => "text_move_up",
            Self::TextMoveDown => "text_move_down",
            Self::TextMoveHome => "text_move_home",
            Self::TextMoveEnd => "text_move_end",
            Self::TextToggleMask => "text_toggle_mask",
            Self::FilterToggleRegex => "filter_toggle_regex",
            Self::FilterToggleCase => "filter_toggle_case",
            Self::FilterBarBlur => "filter_bar_blur",
            Self::FilterBarClear => "filter_bar_clear",
            Self::SpeedSearchNext => "speed_search_next",
            Self::SpeedSearchPrev => "speed_search_prev",
            Self::ModalClose => "modal_close",
            Self::ModalToggle => "modal_toggle",
            Self::ModalActionAlt => "modal_action_alt",
            Self::ScrollPreviewDown => "scroll_preview_down",
            Self::ScrollPreviewUp => "scroll_preview_up",
            Self::FhToggleMarkAnchor => "fh_toggle_mark_anchor",
            Self::FhCycleBranchScope => "fh_cycle_branch_scope",
            Self::FhLoadMore => "fh_load_more",
            Self::FhToggleDetails => "fh_toggle_details",
            Self::FhToggleAffected => "fh_toggle_affected",
            Self::FhViewRepoVersion => "fh_view_repo_version",
            Self::FhGetVersion => "fh_get_version",
            Self::FhToggleFollow => "fh_toggle_follow",
            Self::AnnotateGotoLine => "annotate_goto_line",
            Self::AnnotateNavBack => "annotate_nav_back",
            Self::AnnotateSelectionHistory => "annotate_selection_history",
            Self::AnnotatePreviousRev => "annotate_previous_rev",
            Self::AnnotateThisRev => "annotate_this_rev",
            Self::AnnotateToggleDiff => "annotate_toggle_diff",
            Self::AnnotateToggleDetails => "annotate_toggle_details",
            Self::AnnotateIgnoreWhitespace => "annotate_ignore_whitespace",
            Self::AnnotateDetectMoves => "annotate_detect_moves",
            Self::AnnotateToggleDateMode => "annotate_toggle_date_mode",
            Self::AnnotateCycleColorMode => "annotate_cycle_color_mode",
            Self::ReflogCherryPick => "reflog_cherry_pick",
            Self::ReflogReset => "reflog_reset",
            Self::ReflogLoadMore => "reflog_load_more",
            Self::ReflogJumpInLog => "reflog_jump_in_log",
            Self::TreeSearch => "tree_search",
            Self::TreeGetVersion => "tree_get_version",
            Self::TreeCopyContent => "tree_copy_content",
            Self::TreeExport => "tree_export",
            Self::PatchApply => "patch_apply",
            Self::PatchTogglePreview => "patch_toggle_preview",
            Self::PatchToggleReverse => "patch_toggle_reverse",
            Self::PatchStripInc => "patch_strip_inc",
            Self::PatchStripDec => "patch_strip_dec",
            Self::PatchEditDir => "patch_edit_dir",
            Self::PatchCycleMode => "patch_cycle_mode",
            Self::PatchModeWorkingTree => "patch_mode_working_tree",
            Self::PatchModeIndex => "patch_mode_index",
            Self::PatchModeThreeWay => "patch_mode_three_way",
            Self::ConflictSaveStage => "conflict_save_stage",
            Self::ConflictNextBlock => "conflict_next_block",
            Self::ConflictPrevBlock => "conflict_prev_block",
            Self::ConflictAutoResolve => "conflict_auto_resolve",
            Self::ConflictToggleBase => "conflict_toggle_base",
            Self::ConflictChooseOurs => "conflict_choose_ours",
            Self::ConflictChooseTheirs => "conflict_choose_theirs",
            Self::ConflictChooseBoth => "conflict_choose_both",
            Self::ConflictChooseNeither => "conflict_choose_neither",
            Self::ConflictChooseUnresolved => "conflict_choose_unresolved",
            Self::ConflictInlineEdit => "conflict_inline_edit",
            Self::ConflictAcceptAllOurs => "conflict_accept_all_ours",
            Self::ConflictAcceptAllTheirs => "conflict_accept_all_theirs",
            Self::ConflictMergetool => "conflict_mergetool",
            Self::ConflictExternalMergetool => "conflict_external_mergetool",
            Self::ConflictRevertResolved => "conflict_revert_resolved",
            Self::BranchesPopupFetch => "branches_popup_fetch",
            Self::BranchesPopupSettings => "branches_popup_settings",
            Self::BranchCleanupCycleBase => "branch_cleanup_cycle_base",
            Self::BranchCleanupDelete => "branch_cleanup_delete",
            Self::WorktreeNew => "worktree_new",
            Self::WorktreeToggleLock => "worktree_toggle_lock",
            Self::WorktreeRemove => "worktree_remove",
            Self::WorktreePrune => "worktree_prune",
            Self::RemoteAdd => "remote_add",
            Self::RemoteRename => "remote_rename",
            Self::RemoteEditUrl => "remote_edit_url",
            Self::RemoteEditPushUrl => "remote_edit_push_url",
            Self::RemoteRemove => "remote_remove",
            Self::RepoOpenPath => "repo_open_path",
            Self::RepoForgetRecent => "repo_forget_recent",
            Self::PushEditTarget => "push_edit_target",
            Self::PushCycleRemote => "push_cycle_remote",
            Self::PushDefineRemote => "push_define_remote",
            Self::PushCycleTags => "push_cycle_tags",
            Self::PushCycleForce => "push_cycle_force",
            Self::PushToggleUpstream => "push_toggle_upstream",
            Self::PushToggleNoVerify => "push_toggle_no_verify",
            Self::PushToggleDiff => "push_toggle_diff",
            Self::PushConfirm => "push_confirm",
            Self::WelcomeInit => "welcome_init",
            Self::WelcomeClone => "welcome_clone",
            Self::WelcomeOpen => "welcome_open",
            Self::MenuDeleteShortcut => "menu_delete_shortcut",
            Self::DialogToggleSecondary => "dialog_toggle_secondary",
            Self::DialogFetch => "dialog_fetch",
            Self::DialogConfirmYes => "dialog_confirm_yes",
            Self::DialogConfirmNo => "dialog_confirm_no",
            Self::DialogOptCheckout => "dialog_opt_checkout",
            Self::DialogOptOverwrite => "dialog_opt_overwrite",
            Self::DialogOptTrack => "dialog_opt_track",
            Self::DialogOptUntracked => "dialog_opt_untracked",
            Self::DialogOptKeepIndex => "dialog_opt_keep_index",
            Self::DialogPatchToFile => "dialog_patch_to_file",
            Self::DialogPatchToClipboard => "dialog_patch_to_clipboard",
            Self::DialogPatchReverse => "dialog_patch_reverse",
            Self::RebaseMoveUp => "rebase_move_up",
            Self::RebaseMoveDown => "rebase_move_down",
            Self::RebaseToggleNoVerify => "rebase_toggle_no_verify",
            Self::RebaseToggleDiff => "rebase_toggle_diff",
            Self::RebaseCycleAction => "rebase_cycle_action",
            Self::RebasePick => "rebase_pick",
            Self::RebaseReword => "rebase_reword",
            Self::RebaseEdit => "rebase_edit",
            Self::RebaseSquash => "rebase_squash",
            Self::RebaseFixup => "rebase_fixup",
            Self::RebaseDrop => "rebase_drop",
            Self::Unknown(s) => s.as_str(),
        }
    }

    pub fn is_active(&self) -> bool {
        !matches!(self, Self::Noop | Self::Unknown(_))
    }

    /// Whether this action is a user-facing main-workspace command eligible for
    /// auto-discovery in the `?` command palette when unbound.
    pub fn is_workspace_command(&self) -> bool {
        matches!(
            self,
            Self::Quit
                | Self::Help
                | Self::ContextMenu
                | Self::Refresh
                | Self::TabCommit
                | Self::TabLog
                | Self::TabBranches
                | Self::TabStash
                | Self::TabConsole
                | Self::FocusNext
                | Self::FocusPrev
                | Self::ToggleBranchesPopup
                | Self::ToggleBranchesPane
                | Self::GitFetch
                | Self::GitPull
                | Self::GitPullDialog
                | Self::GitRebaseDialog
                | Self::GitPush
                | Self::UpdateProject
                | Self::ConfigureRemotes
                | Self::SwitchRepository
                | Self::CloneRepository
                | Self::Worktrees
                | Self::ResolveConflicts
                | Self::UpdateSubmodules
                | Self::Unshallow
                | Self::LogLoadMore
                | Self::BisectGood
                | Self::BisectBad
                | Self::BisectSkip
                | Self::BisectReset
                | Self::CycleGpgSign
                | Self::Palette
                | Self::ToggleGlyphMode
                | Self::CycleGraphRenderer
                | Self::GitStatusProbe
                | Self::GotoRevision
                | Self::CompareOrDiff
                | Self::CompareVersions
                | Self::SwapCompareDirection
                | Self::ToggleLogRowSelection
                | Self::ToggleOnlyAffectedChanges
                | Self::ToggleNoMerges
                | Self::ToggleLinearBek
                | Self::LogSpeedSearch
                | Self::MaximizeCommitMessage
                | Self::OpenReflog
                | Self::CopyHash
                | Self::CopyCommitMessage
                | Self::CopyRowSummary
                | Self::CopyFilePath
                | Self::CopyFilePatch
                | Self::CompareFileWithLocal
                | Self::Checkout
                | Self::NewBranch
                | Self::ChooseParent
                | Self::FocusFilter
                | Self::FileHistory
                | Self::Annotate
                | Self::Uncommit
                | Self::Reword
                | Self::DropCommit
                | Self::BranchSearch
                | Self::ToggleFavorite
                | Self::RenameBranch
                | Self::DeleteBranch
                | Self::NavigateBranch
                | Self::FocusCommitMsg
                | Self::ToggleStage
                | Self::StageSelection
                | Self::UnstageSelection
                | Self::Commit
                | Self::CommitAndPush
                | Self::ToggleAmend
                | Self::ToggleSignoff
                | Self::CommitHistory
                | Self::SelectAll
                | Self::DiscardChanges
                | Self::ToggleGroup
                | Self::EditFile
                | Self::ToggleVisual
                | Self::RollbackSelection
                | Self::UndoRollback
                | Self::SwitchDiffSide
                | Self::ThreeWayInspector
                | Self::PrevHunk
                | Self::NextHunk
                | Self::PrevFile
                | Self::NextFile
                | Self::PrevCommit
                | Self::NextCommit
                | Self::ToggleSideBySide
                | Self::CycleDiffContext
                | Self::CycleDiffWhitespace
                | Self::ToggleDiffSoftWrap
                | Self::DiffScrollLeft
                | Self::DiffScrollRight
                | Self::DiffSearch
                | Self::DiffSearchNext
                | Self::DiffSearchPrev
                | Self::CycleDiffDock
                | Self::ZoomDiff
                | Self::StashNew
                | Self::StashApply
                | Self::StashPop
                | Self::StashDrop
                | Self::StashBranch
                | Self::StashClear
                | Self::ApplyPatch
                | Self::ApplyPatchClipboard
                | Self::BrowseRevision
                | Self::CollapseLinearBranch
                | Self::ExpandLinearBranch
                | Self::CollapseAllLinearBranches
                | Self::ExpandAllLinearBranches
                | Self::NavLogBack
                | Self::NavLogForward
                | Self::ToggleBranchCompareTreeDiff
                | Self::ChangesExpandAll
                | Self::ChangesCollapseAll
                | Self::EditCommitMessageExternal
                | Self::FilterBranch
                | Self::FilterUser
                | Self::FilterDate
                | Self::FilterPaths
                | Self::ClearLogFilters
                | Self::OpenPresentationMenu
                | Self::ToggleHooks
                | Self::ToggleAllowEmpty
                | Self::ToggleAuthor
                | Self::UndoLastCommit
                | Self::ToggleStageRowSelection
                | Self::ToggleBranchRowSelection
                | Self::ResizePaneLeft
                | Self::ResizePaneRight
                | Self::ResizePaneUp
                | Self::ResizePaneDown
                | Self::ResetPaneLayout
                | Self::StashAllChanges
                | Self::ToggleCommitDiff
                | Self::OngoingContinue
                | Self::OngoingSkip
                | Self::OngoingAbort
        )
    }

    pub(crate) fn all_active() -> Vec<Self> {
        let all = vec![
            Self::Quit,
            Self::Help,
            Self::ContextMenu,
            Self::Refresh,
            Self::TabCommit,
            Self::TabLog,
            Self::TabBranches,
            Self::TabStash,
            Self::TabConsole,
            Self::FocusNext,
            Self::FocusPrev,
            Self::ToggleBranchesPopup,
            Self::ToggleBranchesPane,
            Self::GitFetch,
            Self::GitPull,
            Self::GitPullDialog,
            Self::GitRebaseDialog,
            Self::GitPush,
            Self::UpdateProject,
            Self::ConfigureRemotes,
            Self::SwitchRepository,
            Self::CloneRepository,
            Self::Worktrees,
            Self::ResolveConflicts,
            Self::UpdateSubmodules,
            Self::Unshallow,
            Self::LogLoadMore,
            Self::BisectGood,
            Self::BisectBad,
            Self::BisectSkip,
            Self::BisectReset,
            Self::CycleGpgSign,
            Self::Palette,
            Self::ToggleGlyphMode,
            Self::CycleGraphRenderer,
            Self::GitStatusProbe,
            Self::GotoRevision,
            Self::CursorDown,
            Self::CursorUp,
            Self::GotoTop,
            Self::GotoBottom,
            Self::PageDownHalf,
            Self::PageUpHalf,
            Self::CompareOrDiff,
            Self::CompareVersions,
            Self::SwapCompareDirection,
            Self::ToggleLogRowSelection,
            Self::ToggleOnlyAffectedChanges,
            Self::ToggleNoMerges,
            Self::ToggleLinearBek,
            Self::LogSpeedSearch,
            Self::MaximizeCommitMessage,
            Self::OpenReflog,
            Self::CopyHash,
            Self::CopyCommitMessage,
            Self::CopyRowSummary,
            Self::CopyFilePath,
            Self::CopyFilePatch,
            Self::CompareFileWithLocal,
            Self::Checkout,
            Self::NewBranch,
            Self::ChooseParent,
            Self::FocusFilter,
            Self::FileHistory,
            Self::Annotate,
            Self::Uncommit,
            Self::Reword,
            Self::DropCommit,
            Self::BranchSearch,
            Self::ToggleFavorite,
            Self::RenameBranch,
            Self::DeleteBranch,
            Self::NavigateBranch,
            Self::FocusCommitMsg,
            Self::ToggleStage,
            Self::StageSelection,
            Self::UnstageSelection,
            Self::Commit,
            Self::CommitAndPush,
            Self::ToggleAmend,
            Self::ToggleSignoff,
            Self::CommitHistory,
            Self::SelectAll,
            Self::DiscardChanges,
            Self::ToggleGroup,
            Self::EditFile,
            Self::ToggleVisual,
            Self::RollbackSelection,
            Self::UndoRollback,
            Self::SwitchDiffSide,
            Self::ThreeWayInspector,
            Self::PrevHunk,
            Self::NextHunk,
            Self::PrevFile,
            Self::NextFile,
            Self::PrevCommit,
            Self::NextCommit,
            Self::ToggleSideBySide,
            Self::CycleDiffContext,
            Self::CycleDiffWhitespace,
            Self::ToggleDiffSoftWrap,
            Self::DiffScrollLeft,
            Self::DiffScrollRight,
            Self::DiffSearch,
            Self::DiffSearchNext,
            Self::DiffSearchPrev,
            Self::CycleDiffDock,
            Self::ZoomDiff,
            Self::StashNew,
            Self::StashApply,
            Self::StashPop,
            Self::StashDrop,
            Self::StashBranch,
            Self::StashClear,
            Self::ApplyPatch,
            Self::ApplyPatchClipboard,
            Self::BrowseRevision,
            Self::CollapseLinearBranch,
            Self::ExpandLinearBranch,
            Self::CollapseAllLinearBranches,
            Self::ExpandAllLinearBranches,
            Self::NavLogBack,
            Self::NavLogForward,
            Self::ToggleBranchCompareTreeDiff,
            Self::ChangesExpandAll,
            Self::ChangesCollapseAll,
            Self::EditCommitMessageExternal,
            Self::FilterBranch,
            Self::FilterUser,
            Self::FilterDate,
            Self::FilterPaths,
            Self::ClearLogFilters,
            Self::OpenPresentationMenu,
            Self::ToggleHooks,
            Self::ToggleAllowEmpty,
            Self::ToggleAuthor,
            Self::UndoLastCommit,
            Self::ToggleStageRowSelection,
            Self::ToggleBranchRowSelection,
            Self::ResizePaneLeft,
            Self::ResizePaneRight,
            Self::ResizePaneUp,
            Self::ResizePaneDown,
            Self::ResetPaneLayout,
            Self::StashAllChanges,
            Self::ToggleCommitDiff,
            Self::OngoingContinue,
            Self::OngoingSkip,
            Self::OngoingAbort,
            Self::ForceQuit,
            Self::NotificationActivate,
            Self::NotificationDismiss,
            Self::Confirm,
            Self::Cancel,
            Self::PageDown,
            Self::PageUp,
            Self::NavLeft,
            Self::NavRight,
            Self::ExtendSelectionDown,
            Self::ExtendSelectionUp,
            Self::CursorDownOnly,
            Self::CursorUpOnly,
            Self::DiffScrollLeftFast,
            Self::DiffScrollRightFast,
            Self::GotoSecondParent,
            Self::DiffPageDown,
            Self::TextConfirm,
            Self::TextCancel,
            Self::TextSubmit,
            Self::TextNewline,
            Self::TextBackspace,
            Self::TextDelete,
            Self::TextDeleteWord,
            Self::TextClearLine,
            Self::TextSelectAll,
            Self::TextUndo,
            Self::TextRedo,
            Self::TextReformat,
            Self::TextComplete,
            Self::TextMoveLeft,
            Self::TextMoveRight,
            Self::TextMoveUp,
            Self::TextMoveDown,
            Self::TextMoveHome,
            Self::TextMoveEnd,
            Self::TextToggleMask,
            Self::FilterToggleRegex,
            Self::FilterToggleCase,
            Self::FilterBarBlur,
            Self::FilterBarClear,
            Self::SpeedSearchNext,
            Self::SpeedSearchPrev,
            Self::ModalClose,
            Self::ModalToggle,
            Self::ModalActionAlt,
            Self::ScrollPreviewDown,
            Self::ScrollPreviewUp,
            Self::FhToggleMarkAnchor,
            Self::FhCycleBranchScope,
            Self::FhLoadMore,
            Self::FhToggleDetails,
            Self::FhToggleAffected,
            Self::FhViewRepoVersion,
            Self::FhGetVersion,
            Self::FhToggleFollow,
            Self::AnnotateGotoLine,
            Self::AnnotateNavBack,
            Self::AnnotateSelectionHistory,
            Self::AnnotatePreviousRev,
            Self::AnnotateThisRev,
            Self::AnnotateToggleDiff,
            Self::AnnotateToggleDetails,
            Self::AnnotateIgnoreWhitespace,
            Self::AnnotateDetectMoves,
            Self::AnnotateToggleDateMode,
            Self::AnnotateCycleColorMode,
            Self::ReflogCherryPick,
            Self::ReflogReset,
            Self::ReflogLoadMore,
            Self::ReflogJumpInLog,
            Self::TreeSearch,
            Self::TreeGetVersion,
            Self::TreeCopyContent,
            Self::TreeExport,
            Self::PatchApply,
            Self::PatchTogglePreview,
            Self::PatchToggleReverse,
            Self::PatchStripInc,
            Self::PatchStripDec,
            Self::PatchEditDir,
            Self::PatchCycleMode,
            Self::PatchModeWorkingTree,
            Self::PatchModeIndex,
            Self::PatchModeThreeWay,
            Self::ConflictSaveStage,
            Self::ConflictNextBlock,
            Self::ConflictPrevBlock,
            Self::ConflictAutoResolve,
            Self::ConflictToggleBase,
            Self::ConflictChooseOurs,
            Self::ConflictChooseTheirs,
            Self::ConflictChooseBoth,
            Self::ConflictChooseNeither,
            Self::ConflictChooseUnresolved,
            Self::ConflictInlineEdit,
            Self::ConflictAcceptAllOurs,
            Self::ConflictAcceptAllTheirs,
            Self::ConflictMergetool,
            Self::ConflictExternalMergetool,
            Self::ConflictRevertResolved,
            Self::BranchesPopupFetch,
            Self::BranchesPopupSettings,
            Self::BranchCleanupCycleBase,
            Self::BranchCleanupDelete,
            Self::WorktreeNew,
            Self::WorktreeToggleLock,
            Self::WorktreeRemove,
            Self::WorktreePrune,
            Self::RemoteAdd,
            Self::RemoteRename,
            Self::RemoteEditUrl,
            Self::RemoteEditPushUrl,
            Self::RemoteRemove,
            Self::RepoOpenPath,
            Self::RepoForgetRecent,
            Self::PushEditTarget,
            Self::PushCycleRemote,
            Self::PushDefineRemote,
            Self::PushCycleTags,
            Self::PushCycleForce,
            Self::PushToggleUpstream,
            Self::PushToggleNoVerify,
            Self::PushToggleDiff,
            Self::PushConfirm,
            Self::WelcomeInit,
            Self::WelcomeClone,
            Self::WelcomeOpen,
            Self::MenuDeleteShortcut,
            Self::DialogToggleSecondary,
            Self::DialogFetch,
            Self::DialogConfirmYes,
            Self::DialogConfirmNo,
            Self::DialogOptCheckout,
            Self::DialogOptOverwrite,
            Self::DialogOptTrack,
            Self::DialogOptUntracked,
            Self::DialogOptKeepIndex,
            Self::DialogPatchToFile,
            Self::DialogPatchToClipboard,
            Self::DialogPatchReverse,
            Self::RebaseMoveUp,
            Self::RebaseMoveDown,
            Self::RebaseToggleNoVerify,
            Self::RebaseToggleDiff,
            Self::RebaseCycleAction,
            Self::RebasePick,
            Self::RebaseReword,
            Self::RebaseEdit,
            Self::RebaseSquash,
            Self::RebaseFixup,
            Self::RebaseDrop,
        ];
        // Compile-time guard: adding a new KeyAction variant forces updating `all` above.
        for a in &all {
            match a {
                Self::Noop
                | Self::Unknown(_)
                | Self::Quit
                | Self::Help
                | Self::ContextMenu
                | Self::Refresh
                | Self::TabCommit
                | Self::TabLog
                | Self::TabBranches
                | Self::TabStash
                | Self::TabConsole
                | Self::FocusNext
                | Self::FocusPrev
                | Self::ToggleBranchesPopup
                | Self::ToggleBranchesPane
                | Self::GitFetch
                | Self::GitPull
                | Self::GitPullDialog
                | Self::GitRebaseDialog
                | Self::GitPush
                | Self::UpdateProject
                | Self::ConfigureRemotes
                | Self::SwitchRepository
                | Self::CloneRepository
                | Self::Worktrees
                | Self::ResolveConflicts
                | Self::UpdateSubmodules
                | Self::Unshallow
                | Self::LogLoadMore
                | Self::BisectGood
                | Self::BisectBad
                | Self::BisectSkip
                | Self::BisectReset
                | Self::CycleGpgSign
                | Self::Palette
                | Self::ToggleGlyphMode
                | Self::CycleGraphRenderer
                | Self::GitStatusProbe
                | Self::GotoRevision
                | Self::CursorDown
                | Self::CursorUp
                | Self::GotoTop
                | Self::GotoBottom
                | Self::PageDownHalf
                | Self::PageUpHalf
                | Self::CompareOrDiff
                | Self::CompareVersions
                | Self::SwapCompareDirection
                | Self::ToggleLogRowSelection
                | Self::ToggleOnlyAffectedChanges
                | Self::ToggleNoMerges
                | Self::ToggleLinearBek
                | Self::LogSpeedSearch
                | Self::MaximizeCommitMessage
                | Self::OpenReflog
                | Self::CopyHash
                | Self::CopyCommitMessage
                | Self::CopyRowSummary
                | Self::CopyFilePath
                | Self::CopyFilePatch
                | Self::CompareFileWithLocal
                | Self::Checkout
                | Self::NewBranch
                | Self::ChooseParent
                | Self::FocusFilter
                | Self::FileHistory
                | Self::Annotate
                | Self::Uncommit
                | Self::Reword
                | Self::DropCommit
                | Self::BranchSearch
                | Self::ToggleFavorite
                | Self::RenameBranch
                | Self::DeleteBranch
                | Self::NavigateBranch
                | Self::FocusCommitMsg
                | Self::ToggleStage
                | Self::StageSelection
                | Self::UnstageSelection
                | Self::Commit
                | Self::CommitAndPush
                | Self::ToggleAmend
                | Self::ToggleSignoff
                | Self::CommitHistory
                | Self::SelectAll
                | Self::DiscardChanges
                | Self::ToggleGroup
                | Self::EditFile
                | Self::ToggleVisual
                | Self::RollbackSelection
                | Self::UndoRollback
                | Self::SwitchDiffSide
                | Self::ThreeWayInspector
                | Self::PrevHunk
                | Self::NextHunk
                | Self::PrevFile
                | Self::NextFile
                | Self::PrevCommit
                | Self::NextCommit
                | Self::ToggleSideBySide
                | Self::CycleDiffContext
                | Self::CycleDiffWhitespace
                | Self::ToggleDiffSoftWrap
                | Self::DiffScrollLeft
                | Self::DiffScrollRight
                | Self::DiffSearch
                | Self::DiffSearchNext
                | Self::DiffSearchPrev
                | Self::CycleDiffDock
                | Self::ZoomDiff
                | Self::StashNew
                | Self::StashApply
                | Self::StashPop
                | Self::StashDrop
                | Self::StashBranch
                | Self::StashClear
                | Self::ApplyPatch
                | Self::ApplyPatchClipboard
                | Self::BrowseRevision
                | Self::CollapseLinearBranch
                | Self::ExpandLinearBranch
                | Self::CollapseAllLinearBranches
                | Self::ExpandAllLinearBranches
                | Self::NavLogBack
                | Self::NavLogForward
                | Self::ToggleBranchCompareTreeDiff
                | Self::ChangesExpandAll
                | Self::ChangesCollapseAll
                | Self::EditCommitMessageExternal
                | Self::FilterBranch
                | Self::FilterUser
                | Self::FilterDate
                | Self::FilterPaths
                | Self::ClearLogFilters
                | Self::OpenPresentationMenu
                | Self::ToggleHooks
                | Self::ToggleAllowEmpty
                | Self::ToggleAuthor
                | Self::UndoLastCommit
                | Self::ToggleStageRowSelection
                | Self::ToggleBranchRowSelection
                | Self::ResizePaneLeft
                | Self::ResizePaneRight
                | Self::ResizePaneUp
                | Self::ResizePaneDown
                | Self::ResetPaneLayout
                | Self::StashAllChanges
                | Self::ToggleCommitDiff
                | Self::OngoingContinue
                | Self::OngoingSkip
                | Self::OngoingAbort
                | Self::ForceQuit
                | Self::NotificationActivate
                | Self::NotificationDismiss
                | Self::Confirm
                | Self::Cancel
                | Self::PageDown
                | Self::PageUp
                | Self::NavLeft
                | Self::NavRight
                | Self::ExtendSelectionDown
                | Self::ExtendSelectionUp
                | Self::CursorDownOnly
                | Self::CursorUpOnly
                | Self::DiffScrollLeftFast
                | Self::DiffScrollRightFast
                | Self::GotoSecondParent
                | Self::DiffPageDown
                | Self::TextConfirm
                | Self::TextCancel
                | Self::TextSubmit
                | Self::TextNewline
                | Self::TextBackspace
                | Self::TextDelete
                | Self::TextDeleteWord
                | Self::TextClearLine
                | Self::TextSelectAll
                | Self::TextUndo
                | Self::TextRedo
                | Self::TextReformat
                | Self::TextComplete
                | Self::TextMoveLeft
                | Self::TextMoveRight
                | Self::TextMoveUp
                | Self::TextMoveDown
                | Self::TextMoveHome
                | Self::TextMoveEnd
                | Self::TextToggleMask
                | Self::FilterToggleRegex
                | Self::FilterToggleCase
                | Self::FilterBarBlur
                | Self::FilterBarClear
                | Self::SpeedSearchNext
                | Self::SpeedSearchPrev
                | Self::ModalClose
                | Self::ModalToggle
                | Self::ModalActionAlt
                | Self::ScrollPreviewDown
                | Self::ScrollPreviewUp
                | Self::FhToggleMarkAnchor
                | Self::FhCycleBranchScope
                | Self::FhLoadMore
                | Self::FhToggleDetails
                | Self::FhToggleAffected
                | Self::FhViewRepoVersion
                | Self::FhGetVersion
                | Self::FhToggleFollow
                | Self::AnnotateGotoLine
                | Self::AnnotateNavBack
                | Self::AnnotateSelectionHistory
                | Self::AnnotatePreviousRev
                | Self::AnnotateThisRev
                | Self::AnnotateToggleDiff
                | Self::AnnotateToggleDetails
                | Self::AnnotateIgnoreWhitespace
                | Self::AnnotateDetectMoves
                | Self::AnnotateToggleDateMode
                | Self::AnnotateCycleColorMode
                | Self::ReflogCherryPick
                | Self::ReflogReset
                | Self::ReflogLoadMore
                | Self::ReflogJumpInLog
                | Self::TreeSearch
                | Self::TreeGetVersion
                | Self::TreeCopyContent
                | Self::TreeExport
                | Self::PatchApply
                | Self::PatchTogglePreview
                | Self::PatchToggleReverse
                | Self::PatchStripInc
                | Self::PatchStripDec
                | Self::PatchEditDir
                | Self::PatchCycleMode
                | Self::PatchModeWorkingTree
                | Self::PatchModeIndex
                | Self::PatchModeThreeWay
                | Self::ConflictSaveStage
                | Self::ConflictNextBlock
                | Self::ConflictPrevBlock
                | Self::ConflictAutoResolve
                | Self::ConflictToggleBase
                | Self::ConflictChooseOurs
                | Self::ConflictChooseTheirs
                | Self::ConflictChooseBoth
                | Self::ConflictChooseNeither
                | Self::ConflictChooseUnresolved
                | Self::ConflictInlineEdit
                | Self::ConflictAcceptAllOurs
                | Self::ConflictAcceptAllTheirs
                | Self::ConflictMergetool
                | Self::ConflictExternalMergetool
                | Self::ConflictRevertResolved
                | Self::BranchesPopupFetch
                | Self::BranchesPopupSettings
                | Self::BranchCleanupCycleBase
                | Self::BranchCleanupDelete
                | Self::WorktreeNew
                | Self::WorktreeToggleLock
                | Self::WorktreeRemove
                | Self::WorktreePrune
                | Self::RemoteAdd
                | Self::RemoteRename
                | Self::RemoteEditUrl
                | Self::RemoteEditPushUrl
                | Self::RemoteRemove
                | Self::RepoOpenPath
                | Self::RepoForgetRecent
                | Self::PushEditTarget
                | Self::PushCycleRemote
                | Self::PushDefineRemote
                | Self::PushCycleTags
                | Self::PushCycleForce
                | Self::PushToggleUpstream
                | Self::PushToggleNoVerify
                | Self::PushToggleDiff
                | Self::PushConfirm
                | Self::WelcomeInit
                | Self::WelcomeClone
                | Self::WelcomeOpen
                | Self::MenuDeleteShortcut
                | Self::DialogToggleSecondary
                | Self::DialogFetch
                | Self::DialogConfirmYes
                | Self::DialogConfirmNo
                | Self::DialogOptCheckout
                | Self::DialogOptOverwrite
                | Self::DialogOptTrack
                | Self::DialogOptUntracked
                | Self::DialogOptKeepIndex
                | Self::DialogPatchToFile
                | Self::DialogPatchToClipboard
                | Self::DialogPatchReverse
                | Self::RebaseMoveUp
                | Self::RebaseMoveDown
                | Self::RebaseToggleNoVerify
                | Self::RebaseToggleDiff
                | Self::RebaseCycleAction
                | Self::RebasePick
                | Self::RebaseReword
                | Self::RebaseEdit
                | Self::RebaseSquash
                | Self::RebaseFixup
                | Self::RebaseDrop => {}
            }
        }
        all
    }

    /// Returns the default i18n key for this action's footer pill label, if any.
    pub fn footer_pill_key(&self) -> Option<&'static str> {
        Some(match self {
            Self::Noop | Self::Unknown(_) => return None,
            Self::Quit => "view.footer.pill.quit",
            Self::Help => "view.footer.pill.help",
            Self::ContextMenu => "view.footer.pill.menu",
            Self::Refresh => "view.footer.pill.refresh",
            Self::TabCommit => "view.footer.pill.tab_commit",
            Self::TabLog => "view.footer.pill.tab_log",
            Self::TabBranches => "view.footer.pill.tab_branches",
            Self::TabStash => "view.footer.pill.tab_stash",
            Self::TabConsole => "view.footer.pill.tab_console",
            Self::FocusNext => "view.footer.pill.focus_next",
            Self::FocusPrev => "view.footer.pill.focus_prev",
            Self::ToggleBranchesPopup => "view.footer.pill.branches",
            Self::ToggleBranchesPane => "view.footer.pill.branches_pane",
            Self::GitFetch => "view.footer.pill.fetch",
            Self::GitPull => "view.footer.pill.pull",
            Self::GitPullDialog => "view.footer.pill.pull_dialog",
            Self::GitRebaseDialog => "view.footer.pill.rebase_dialog",
            Self::GitPush => "view.footer.pill.push",
            Self::UpdateProject => "view.footer.pill.update_project",
            Self::ConfigureRemotes => "view.footer.pill.configure_remotes",
            Self::SwitchRepository => "view.footer.pill.switch_repository",
            Self::CloneRepository => "view.footer.pill.clone_repository",
            Self::Worktrees => "view.footer.pill.worktrees",
            Self::ResolveConflicts => "view.footer.pill.resolve_conflicts",
            Self::UpdateSubmodules => "view.footer.pill.update_submodules",
            Self::Unshallow => "view.footer.pill.unshallow",
            Self::LogLoadMore => "view.footer.pill.log_load_more",
            Self::BisectGood => "view.footer.pill.bisect_good",
            Self::BisectBad => "view.footer.pill.bisect_bad",
            Self::BisectSkip => "view.footer.pill.bisect_skip",
            Self::BisectReset => "view.footer.pill.bisect_reset",
            Self::CycleGpgSign => "view.footer.pill.cycle_gpg_sign",
            Self::Palette => "view.footer.pill.palette",
            Self::ToggleGlyphMode => "view.footer.pill.glyph_mode",
            Self::CycleGraphRenderer => "view.footer.pill.graph_renderer",
            Self::GitStatusProbe => "view.footer.pill.status_probe",
            Self::GotoRevision => "view.footer.pill.goto",
            Self::CursorDown => "view.footer.pill.cursor_down",
            Self::CursorUp => "view.footer.pill.cursor_up",
            Self::GotoTop => "view.footer.pill.goto_top",
            Self::GotoBottom => "view.footer.pill.goto_bottom",
            Self::PageDownHalf => "view.footer.pill.page_down_half",
            Self::PageUpHalf => "view.footer.pill.page_up_half",
            Self::CompareOrDiff | Self::CompareVersions => "view.footer.pill.diff",
            Self::SwapCompareDirection => "view.footer.pill.swap_compare",
            Self::ToggleLogRowSelection => "view.footer.pill.select_row",
            Self::ToggleOnlyAffectedChanges => "view.footer.pill.only_affected",
            Self::ToggleNoMerges => "view.footer.pill.no_merges",
            Self::ToggleLinearBek => "view.footer.pill.linear_bek",
            Self::LogSpeedSearch => "view.footer.pill.speed_search",
            Self::MaximizeCommitMessage => "view.footer.pill.maximize_msg",
            Self::OpenReflog => "view.footer.pill.reflog",
            Self::CopyHash => "view.footer.pill.copy_hash",
            Self::CopyCommitMessage => "view.footer.pill.copy_message",
            Self::CopyRowSummary => "view.footer.pill.copy_summary",
            Self::CopyFilePath => "view.footer.pill.copy_file_path",
            Self::CopyFilePatch => "view.footer.pill.copy_file_patch",
            Self::CompareFileWithLocal => "view.footer.pill.compare_file_with_local",
            Self::Checkout => "view.footer.pill.checkout",
            Self::NewBranch => "view.footer.pill.new_branch",
            Self::ChooseParent => "view.footer.pill.parent",
            Self::FocusFilter => "view.footer.pill.filter",
            Self::FileHistory => "view.footer.pill.file_history",
            Self::Annotate => "view.footer.pill.annotate",
            Self::Uncommit => "view.footer.pill.uncommit",
            Self::Reword => "view.footer.pill.reword",
            Self::DropCommit => "view.footer.pill.drop_commit",
            Self::BranchSearch => "view.footer.pill.search",
            Self::ToggleFavorite => "view.footer.pill.favorite",
            Self::RenameBranch => "view.footer.pill.rename",
            Self::DeleteBranch => "view.footer.pill.delete",
            Self::NavigateBranch => "view.footer.pill.navigate_branch",
            Self::FocusCommitMsg => "view.footer.pill.msg",
            Self::ToggleStage | Self::StageSelection => "view.footer.pill.stage",
            Self::UnstageSelection => "view.footer.pill.unstage",
            Self::Commit => "view.footer.pill.commit",
            Self::CommitAndPush => "view.footer.pill.commit_push",
            Self::ToggleAmend => "view.footer.pill.amend",
            Self::ToggleSignoff => "view.footer.pill.signoff",
            Self::CommitHistory => "view.footer.pill.history",
            Self::SelectAll => "view.footer.pill.select_all",
            Self::DiscardChanges => "view.footer.pill.discard",
            Self::ToggleGroup => "view.footer.pill.group",
            Self::EditFile => "view.footer.pill.edit",
            Self::ToggleVisual => "view.footer.pill.visual",
            Self::RollbackSelection => "view.footer.pill.rollback",
            Self::UndoRollback => "view.footer.pill.undo_rollback",
            Self::SwitchDiffSide => "view.footer.pill.switch_side",
            Self::ThreeWayInspector => "view.footer.pill.three_way",
            Self::PrevHunk => "view.footer.pill.prev_hunk",
            Self::NextHunk => "view.footer.pill.next_hunk",
            Self::PrevFile => "view.footer.pill.prev_file",
            Self::NextFile => "view.footer.pill.next_file",
            Self::PrevCommit => "view.footer.pill.prev_commit",
            Self::NextCommit => "view.footer.pill.next_commit",
            Self::ToggleSideBySide => "view.footer.pill.side_by_side",
            Self::CycleDiffContext => "view.footer.pill.context",
            Self::CycleDiffWhitespace => "view.footer.pill.whitespace",
            Self::ToggleDiffSoftWrap => "view.footer.pill.soft_wrap",
            Self::DiffScrollLeft => "view.footer.pill.scroll_left",
            Self::DiffScrollRight => "view.footer.pill.scroll_right",
            Self::DiffSearch => "view.footer.pill.search",
            Self::DiffSearchNext => "view.footer.pill.search_next",
            Self::DiffSearchPrev => "view.footer.pill.search_prev",
            Self::CycleDiffDock => "view.footer.pill.dock",
            Self::ZoomDiff => "view.footer.pill.zoom",
            Self::StashNew => "view.footer.pill.stash_new",
            Self::StashApply => "view.footer.pill.stash_apply",
            Self::StashPop => "view.footer.pill.pop",
            Self::StashDrop => "view.footer.pill.drop",
            Self::StashBranch => "view.footer.pill.new_branch",
            Self::StashClear => "view.footer.pill.stash_clear",
            Self::ApplyPatch | Self::ApplyPatchClipboard => "view.footer.pill.apply_patch",
            Self::BrowseRevision => "view.footer.pill.browse_revision",
            Self::CollapseLinearBranch => "view.footer.pill.collapse",
            Self::ExpandLinearBranch => "view.footer.pill.expand",
            Self::CollapseAllLinearBranches => "view.footer.pill.collapse_all",
            Self::ExpandAllLinearBranches => "view.footer.pill.expand_all",
            Self::NavLogBack => "view.footer.pill.nav_log_back",
            Self::NavLogForward => "view.footer.pill.nav_log_forward",
            Self::ToggleBranchCompareTreeDiff => "view.footer.pill.branch_compare_tree_diff",
            Self::ChangesExpandAll => "view.footer.pill.expand_all",
            Self::ChangesCollapseAll => "view.footer.pill.collapse_all",
            Self::EditCommitMessageExternal => "view.footer.pill.edit",
            Self::FilterBranch => "view.footer.pill.filter_branch",
            Self::FilterUser => "view.footer.pill.filter_user",
            Self::FilterDate => "view.footer.pill.filter_date",
            Self::FilterPaths => "view.footer.pill.filter_paths",
            Self::ClearLogFilters => "view.footer.pill.clear_filters",
            Self::OpenPresentationMenu => "view.footer.pill.presentation",
            Self::ToggleHooks => "view.footer.pill.hooks",
            Self::ToggleAllowEmpty => "view.footer.pill.allow_empty",
            Self::ToggleAuthor => "view.footer.pill.author",
            Self::UndoLastCommit => "view.footer.pill.undo_commit",
            Self::ToggleStageRowSelection | Self::ToggleBranchRowSelection => {
                "view.footer.pill.select_row"
            }
            Self::ResizePaneLeft => "view.footer.pill.resize_left",
            Self::ResizePaneRight => "view.footer.pill.resize_right",
            Self::ResizePaneUp => "view.footer.pill.resize_up",
            Self::ResizePaneDown => "view.footer.pill.resize_down",
            Self::ResetPaneLayout => "view.footer.pill.reset_layout",
            Self::StashAllChanges => "view.footer.pill.stash_new",
            Self::ToggleCommitDiff => "view.footer.pill.diff_toggle",
            Self::OngoingContinue => "view.footer.pill.ongoing_continue",
            Self::OngoingSkip => "view.footer.pill.ongoing_skip",
            Self::OngoingAbort => "view.footer.pill.ongoing_abort",
            Self::ForceQuit
            | Self::NotificationActivate
            | Self::NotificationDismiss
            | Self::Confirm
            | Self::Cancel
            | Self::PageDown
            | Self::PageUp
            | Self::NavLeft
            | Self::NavRight
            | Self::ExtendSelectionDown
            | Self::ExtendSelectionUp
            | Self::CursorDownOnly
            | Self::CursorUpOnly
            | Self::DiffScrollLeftFast
            | Self::DiffScrollRightFast
            | Self::GotoSecondParent
            | Self::DiffPageDown
            | Self::TextConfirm
            | Self::TextCancel
            | Self::TextSubmit
            | Self::TextNewline
            | Self::TextBackspace
            | Self::TextDelete
            | Self::TextDeleteWord
            | Self::TextClearLine
            | Self::TextSelectAll
            | Self::TextUndo
            | Self::TextRedo
            | Self::TextReformat
            | Self::TextComplete
            | Self::TextMoveLeft
            | Self::TextMoveRight
            | Self::TextMoveUp
            | Self::TextMoveDown
            | Self::TextMoveHome
            | Self::TextMoveEnd
            | Self::TextToggleMask
            | Self::FilterToggleRegex
            | Self::FilterToggleCase
            | Self::FilterBarBlur
            | Self::FilterBarClear
            | Self::SpeedSearchNext
            | Self::SpeedSearchPrev
            | Self::ModalClose
            | Self::ModalToggle
            | Self::ModalActionAlt
            | Self::ScrollPreviewDown
            | Self::ScrollPreviewUp
            | Self::FhToggleMarkAnchor
            | Self::FhCycleBranchScope
            | Self::FhLoadMore
            | Self::FhToggleDetails
            | Self::FhToggleAffected
            | Self::FhViewRepoVersion
            | Self::FhGetVersion
            | Self::FhToggleFollow
            | Self::AnnotateGotoLine
            | Self::AnnotateNavBack
            | Self::AnnotateSelectionHistory
            | Self::AnnotatePreviousRev
            | Self::AnnotateThisRev
            | Self::AnnotateToggleDiff
            | Self::AnnotateToggleDetails
            | Self::AnnotateIgnoreWhitespace
            | Self::AnnotateDetectMoves
            | Self::AnnotateToggleDateMode
            | Self::AnnotateCycleColorMode
            | Self::ReflogCherryPick
            | Self::ReflogReset
            | Self::ReflogLoadMore
            | Self::ReflogJumpInLog
            | Self::TreeSearch
            | Self::TreeGetVersion
            | Self::TreeCopyContent
            | Self::TreeExport
            | Self::PatchApply
            | Self::PatchTogglePreview
            | Self::PatchToggleReverse
            | Self::PatchStripInc
            | Self::PatchStripDec
            | Self::PatchEditDir
            | Self::PatchCycleMode
            | Self::PatchModeWorkingTree
            | Self::PatchModeIndex
            | Self::PatchModeThreeWay
            | Self::ConflictSaveStage
            | Self::ConflictNextBlock
            | Self::ConflictPrevBlock
            | Self::ConflictAutoResolve
            | Self::ConflictToggleBase
            | Self::ConflictChooseOurs
            | Self::ConflictChooseTheirs
            | Self::ConflictChooseBoth
            | Self::ConflictChooseNeither
            | Self::ConflictChooseUnresolved
            | Self::ConflictInlineEdit
            | Self::ConflictAcceptAllOurs
            | Self::ConflictAcceptAllTheirs
            | Self::ConflictMergetool
            | Self::ConflictExternalMergetool
            | Self::ConflictRevertResolved
            | Self::BranchesPopupFetch
            | Self::BranchesPopupSettings
            | Self::BranchCleanupCycleBase
            | Self::BranchCleanupDelete
            | Self::WorktreeNew
            | Self::WorktreeToggleLock
            | Self::WorktreeRemove
            | Self::WorktreePrune
            | Self::RemoteAdd
            | Self::RemoteRename
            | Self::RemoteEditUrl
            | Self::RemoteEditPushUrl
            | Self::RemoteRemove
            | Self::RepoOpenPath
            | Self::RepoForgetRecent
            | Self::PushEditTarget
            | Self::PushCycleRemote
            | Self::PushDefineRemote
            | Self::PushCycleTags
            | Self::PushCycleForce
            | Self::PushToggleUpstream
            | Self::PushToggleNoVerify
            | Self::PushToggleDiff
            | Self::PushConfirm
            | Self::WelcomeInit
            | Self::WelcomeClone
            | Self::WelcomeOpen
            | Self::MenuDeleteShortcut
            | Self::DialogToggleSecondary
            | Self::DialogFetch
            | Self::DialogConfirmYes
            | Self::DialogConfirmNo
            | Self::DialogOptCheckout
            | Self::DialogOptOverwrite
            | Self::DialogOptTrack
            | Self::DialogOptUntracked
            | Self::DialogOptKeepIndex
            | Self::DialogPatchToFile
            | Self::DialogPatchToClipboard
            | Self::DialogPatchReverse
            | Self::RebaseMoveUp
            | Self::RebaseMoveDown
            | Self::RebaseToggleNoVerify
            | Self::RebaseToggleDiff
            | Self::RebaseCycleAction
            | Self::RebasePick
            | Self::RebaseReword
            | Self::RebaseEdit
            | Self::RebaseSquash
            | Self::RebaseFixup
            | Self::RebaseDrop => return None,
        })
    }
}

impl fmt::Display for KeyAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for KeyAction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for KeyAction {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::parse(&s))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyStroke {
    pub code: KeyCode,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

fn key_token_kind_to_code(kind: jbgit_core::KeyTokenKind) -> KeyCode {
    use jbgit_core::KeyTokenKind;
    match kind {
        KeyTokenKind::Char(c) => KeyCode::Char(c),
        KeyTokenKind::Enter => KeyCode::Enter,
        KeyTokenKind::Esc => KeyCode::Esc,
        KeyTokenKind::Tab => KeyCode::Tab,
        KeyTokenKind::BackTab => KeyCode::BackTab,
        KeyTokenKind::Backspace => KeyCode::Backspace,
        KeyTokenKind::Insert => KeyCode::Insert,
        KeyTokenKind::Delete => KeyCode::Delete,
        KeyTokenKind::Up => KeyCode::Up,
        KeyTokenKind::Down => KeyCode::Down,
        KeyTokenKind::Left => KeyCode::Left,
        KeyTokenKind::Right => KeyCode::Right,
        KeyTokenKind::Home => KeyCode::Home,
        KeyTokenKind::End => KeyCode::End,
        KeyTokenKind::PageUp => KeyCode::PageUp,
        KeyTokenKind::PageDown => KeyCode::PageDown,
        KeyTokenKind::Menu => KeyCode::Menu,
        KeyTokenKind::F(n) => KeyCode::F(n),
    }
}

impl KeyStroke {
    pub fn parse(s: &str) -> Option<Self> {
        let token = jbgit_core::parse_key_token(s).ok()?;
        Some(KeyStroke {
            code: key_token_kind_to_code(token.kind),
            ctrl: token.ctrl,
            alt: token.alt,
            shift: token.shift,
        })
    }

    pub fn is_editor_chord(&self) -> bool {
        self.ctrl
            || self.alt
            || matches!(self.code, KeyCode::Tab | KeyCode::BackTab | KeyCode::F(_))
    }

    pub fn matches(&self, event: &KeyEvent) -> bool {
        let ctrl = event.modifiers.contains(KeyModifiers::CONTROL);
        let alt = event.modifiers.contains(KeyModifiers::ALT);
        let shift = event.modifiers.contains(KeyModifiers::SHIFT);

        if self.ctrl != ctrl || self.alt != alt {
            return false;
        }

        match (self.code, event.code) {
            (KeyCode::Char(a), KeyCode::Char(b)) => {
                if self.ctrl || self.alt {
                    if a.is_ascii_alphabetic() {
                        a.eq_ignore_ascii_case(&b) && self.shift == shift
                    } else {
                        a == b
                    }
                } else if a.is_ascii_uppercase() {
                    a == b || (a.to_ascii_lowercase() == b && shift)
                } else if a.is_ascii_lowercase() {
                    if self.shift {
                        a.eq_ignore_ascii_case(&b) && (shift || b.is_ascii_uppercase())
                    } else {
                        a == b && !shift
                    }
                } else if a == ' ' {
                    b == ' ' && self.shift == shift
                } else {
                    // Shifted punctuation like '?', '{', '}', '+' may include SHIFT in crossterm.
                    a == b
                }
            }
            (KeyCode::BackTab, KeyCode::BackTab) => true,
            (KeyCode::BackTab, KeyCode::Tab) => shift,
            (KeyCode::Tab, KeyCode::BackTab) => self.shift,
            (a, b) => a == b && self.shift == shift,
        }
    }

    pub fn to_display_string(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        let suppress_shift = matches!(self.code, KeyCode::BackTab)
            || matches!(self.code, KeyCode::Char(c) if c.is_ascii_uppercase())
            || (self.code == KeyCode::Tab && self.shift);
        if self.shift && !suppress_shift {
            s.push_str("Shift+");
        }
        match self.code {
            KeyCode::Char(' ') => s.push_str("Space"),
            KeyCode::Char(c) if (self.ctrl || self.alt) && c.is_ascii_alphabetic() => {
                s.push(c.to_ascii_uppercase());
            }
            KeyCode::Char(c) => s.push(c),
            KeyCode::Enter => s.push_str("Enter"),
            KeyCode::Esc => s.push_str("Esc"),
            KeyCode::Backspace => s.push_str("Backspace"),
            KeyCode::Delete => s.push_str("Del"),
            KeyCode::Up => s.push('↑'),
            KeyCode::Down => s.push('↓'),
            KeyCode::Left => s.push('←'),
            KeyCode::Right => s.push('→'),
            KeyCode::Home => s.push_str("Home"),
            KeyCode::End => s.push_str("End"),
            KeyCode::PageUp => s.push_str("PgUp"),
            KeyCode::PageDown => s.push_str("PgDn"),
            KeyCode::Tab if self.shift => s.push_str("Shift+Tab"),
            KeyCode::Tab => s.push_str("Tab"),
            KeyCode::BackTab => s.push_str("Shift+Tab"),
            KeyCode::Menu => s.push_str("Menu"),
            KeyCode::F(n) => s.push_str(&format!("F{n}")),
            _ => s.push('?'),
        }
        s
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySequence {
    pub strokes: Vec<KeyStroke>,
}

impl KeySequence {
    pub fn parse(keys: &[String]) -> Option<Self> {
        if keys.is_empty() {
            return None;
        }
        let mut strokes = Vec::with_capacity(keys.len());
        for k in keys {
            strokes.push(KeyStroke::parse(k)?);
        }
        Some(Self { strokes })
    }

    pub fn starts_with_editor_chord(&self) -> bool {
        self.strokes.first().is_some_and(KeyStroke::is_editor_chord)
    }

    pub fn matches_exact(&self, events: &[KeyEvent]) -> bool {
        if self.strokes.len() != events.len() {
            return false;
        }
        self.strokes
            .iter()
            .zip(events.iter())
            .all(|(stroke, ev)| stroke.matches(ev))
    }

    pub fn matches_prefix(&self, events: &[KeyEvent]) -> bool {
        if events.is_empty() || events.len() >= self.strokes.len() {
            return false;
        }
        self.strokes[..events.len()]
            .iter()
            .zip(events.iter())
            .all(|(stroke, ev)| stroke.matches(ev))
    }

    pub fn to_display_string(&self) -> String {
        self.strokes
            .iter()
            .map(|s| s.to_display_string())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub enum MatchResult<'a> {
    Exact(&'a KeyBindingConfig),
    Prefix,
    None,
}

pub fn match_bindings<'a>(
    bindings: &'a [KeyBindingConfig],
    events: &[KeyEvent],
) -> MatchResult<'a> {
    match_bindings_filtered(bindings, events, |_| true)
}

pub fn match_bindings_filtered<'a, F>(
    bindings: &'a [KeyBindingConfig],
    events: &[KeyEvent],
    mut allow: F,
) -> MatchResult<'a>
where
    F: FnMut(&KeyBindingConfig) -> bool,
{
    let mut prefix_found = false;
    // An explicit `run = "noop"` on exactly `events` unbinds that sequence in this
    // scope: lower-priority bindings (later in this scope, or in later scopes) must
    // not fire. Longer chords that merely start with `events` stay reachable.
    let mut unbound: Option<&'a KeyBindingConfig> = None;

    for binding in bindings {
        let Some(seq) = binding.parsed_seq() else {
            continue;
        };
        if binding.run == KeyAction::Noop {
            if unbound.is_none() && seq.matches_exact(events) {
                unbound = Some(binding);
            }
            continue;
        }
        if !allow(binding) {
            continue;
        }
        if seq.matches_exact(events) {
            if unbound.is_none() {
                return MatchResult::Exact(binding);
            }
            continue;
        }
        if seq.matches_prefix(events) {
            prefix_found = true;
        }
    }

    match (prefix_found, unbound) {
        (true, _) => MatchResult::Prefix,
        (false, Some(noop)) => MatchResult::Exact(noop),
        (false, None) => MatchResult::None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use jbgit_core::{GitOp, PaneId, WorkspaceTab};

    use super::*;
    use crate::app::{Action, AppState};
    use crate::config::{AppConfig, KeymapConfigOverlay};

    #[test]
    fn parse_and_match_keystrokes() {
        let k = KeyStroke::parse("<C-d>").unwrap();
        assert_eq!(k.code, KeyCode::Char('d'));
        assert!(k.ctrl);
        assert!(!k.alt);
        assert_eq!(k.to_display_string(), "Ctrl+D");

        let ev_ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        assert!(k.matches(&ev_ctrl_d));

        let ev_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
        assert!(!k.matches(&ev_d));

        let k_space = KeyStroke::parse("<Space>").unwrap();
        let ev_space = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
        assert!(k_space.matches(&ev_space));

        let k_f2 = KeyStroke::parse("<F2>").unwrap();
        let ev_f2 = KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE);
        assert!(k_f2.matches(&ev_f2));

        let k_a1 = KeyStroke::parse("<A-1>").unwrap();
        let ev_a1 = KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT);
        assert!(k_a1.matches(&ev_a1));

        // Shifted punctuation on Windows/Kitty must match even when SHIFT modifier is present.
        let k_qmark = KeyStroke::parse("?").unwrap();
        let ev_qmark_shift = KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT);
        assert!(k_qmark.matches(&ev_qmark_shift));
        let k_lbrace = KeyStroke::parse("{").unwrap();
        let ev_lbrace_shift = KeyEvent::new(KeyCode::Char('{'), KeyModifiers::SHIFT);
        assert!(k_lbrace.matches(&ev_lbrace_shift));

        // <S-x> (lowercase or uppercase) must match Shift+X and equal "X".
        let k_sx = KeyStroke::parse("<S-x>").unwrap();
        let k_x_upper = KeyStroke::parse("X").unwrap();
        assert_eq!(k_sx, k_x_upper);
        assert!(k_sx.matches(&KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT)));
        assert!(k_sx.matches(&KeyEvent::new(KeyCode::Char('x'), KeyModifiers::SHIFT)));
        assert!(k_sx.matches(&KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE)));
        assert!(!k_sx.matches(&KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)));
        let k_sx_raw = KeyStroke {
            code: KeyCode::Char('x'),
            ctrl: false,
            alt: false,
            shift: true,
        };
        assert!(k_sx_raw.matches(&KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT)));
        assert!(k_sx_raw.matches(&KeyEvent::new(KeyCode::Char('x'), KeyModifiers::SHIFT)));

        // Ctrl+Shift+K must stay distinct from Ctrl+K.
        let k_csk = KeyStroke::parse("<C-S-k>").unwrap();
        let k_ck = KeyStroke::parse("<C-k>").unwrap();
        let ev_csk = KeyEvent::new(
            KeyCode::Char('K'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        let ev_ck = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL);
        assert!(k_csk.matches(&ev_csk));
        assert!(!k_ck.matches(&ev_csk));
        assert!(k_ck.matches(&ev_ck));
        assert!(!k_csk.matches(&ev_ck));
        assert_eq!(k_csk.to_display_string(), "Ctrl+Shift+K");

        // BackTab matches with or without SHIFT modifier.
        let k_bt = KeyStroke::parse("<BackTab>").unwrap();
        assert!(k_bt.matches(&KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)));
        assert_eq!(k_bt.to_display_string(), "Shift+Tab");
    }

    #[test]
    fn default_keymap_has_no_unknown_actions() {
        let cfg = AppConfig::default();
        for scope in crate::config::KeymapScope::ALL {
            for b in cfg.keymap.bindings_for(scope) {
                assert!(
                    !matches!(b.run, KeyAction::Unknown(_)),
                    "unknown action in default keymap ({scope:?}): {:?}",
                    b.run
                );
            }
        }
    }

    #[test]
    fn sequence_exact_and_prefix_matching() {
        let seq = KeySequence::parse(&["g".to_string(), "g".to_string()]).unwrap();
        let ev_g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE);

        assert!(seq.matches_prefix(&[ev_g]));
        assert!(seq.matches_exact(&[ev_g, ev_g]));

        let ev_j = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE);
        assert!(!seq.matches_prefix(&[ev_j]));
        assert!(!seq.matches_exact(&[ev_g, ev_j]));
    }

    #[test]
    fn dynamic_keymap_routing_and_remapping() {
        let config = AppConfig::default();
        let state = AppState::new_with_config(PathBuf::from("."), None, config);

        // 1. Default routing: "R" refreshes
        let ev_r = KeyEvent::new(KeyCode::Char('R'), KeyModifiers::SHIFT);
        let actions = route_dynamic_key(&ev_r, &state);
        assert!(matches!(actions.as_deref(), Some([Action::RefreshAll])));

        // 2. Default routing: single "g" directly jumps to top (zero default chords),
        //    while custom user multi-key overlays still trigger Which-Key + Esc cancellation.
        let ev_g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE);
        let direct_g = route_dynamic_key(&ev_g, &state).expect("single g action");
        assert!(matches!(
            direct_g.as_slice(),
            [Action::LogEdge { bottom: false }]
        ));
        assert!(state.pending_keys.is_empty());

        let chord_ov: KeymapConfigOverlay = toml::from_str(
            r#"
[global]
prepend_keymap = [
    { on = [ "g", "b" ], run = "toggle_branches_popup" },
]
[log]
key_bindings = [
    { on = [ "g", "g" ], run = "goto_top" },
    { on = [ "g", "r" ], run = "goto_revision" },
]
"#,
        )
        .unwrap();
        let mut chord_state = state;
        chord_state.config.keymap.merge_overlay(&chord_ov);
        let first = route_dynamic_key(&ev_g, &chord_state).expect("prefix action");
        assert!(matches!(
            first.as_slice(),
            [Action::SetPendingKeySequence(_)]
        ));
        for a in first {
            chord_state.dispatch(a);
        }
        let completions = pending_completions(&chord_state);
        assert!(completions.iter().any(|(k, _)| k == "g"));
        assert!(completions.iter().any(|(k, _)| k == "r"));
        assert!(completions.iter().any(|(k, _)| k == "b"));
        let second = route_dynamic_key(&ev_g, &chord_state).expect("exact sequence");
        assert!(matches!(
            second.as_slice(),
            [
                Action::ClearPendingKeySequence,
                Action::LogEdge { bottom: false }
            ]
        ));
        for a in second {
            chord_state.dispatch(a);
        }

        // 2b. Esc cancels pending chord cleanly
        let first_esc = route_dynamic_key(&ev_g, &chord_state).expect("prefix");
        assert!(matches!(
            first_esc.as_slice(),
            [Action::SetPendingKeySequence(_)]
        ));
        for a in first_esc {
            chord_state.dispatch(a);
        }
        assert!(!chord_state.pending_keys.is_empty());
        let cancel = route_dynamic_key(
            &KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &chord_state,
        )
        .expect("cancel");
        assert!(matches!(
            cancel.as_slice(),
            [Action::ClearPendingKeySequence]
        ));
        for a in cancel {
            chord_state.dispatch(a);
        }
        assert!(chord_state.pending_keys.is_empty());
        let mut state = chord_state;

        // 3. Diff scope routing: 's' toggles side-by-side
        state.active_tab = WorkspaceTab::Log;
        state.focused_pane = PaneId::LogDetailsDiff;
        state.log.details.diff_preview = true;
        let ev_s_lower = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
        let actions_s = route_dynamic_key(&ev_s_lower, &state);
        assert!(matches!(
            actions_s.as_deref(),
            Some([Action::DiffToggleSideBySide(crate::app::DiffScope::Log)])
        ));

        // 3b. Global remote keys: B (branches popup), F (fetch), P (push)
        state.focused_pane = PaneId::LogCommitTable;
        let ev_b = KeyEvent::new(KeyCode::Char('B'), KeyModifiers::SHIFT);
        assert!(matches!(
            route_dynamic_key(&ev_b, &state).as_deref(),
            Some([Action::OpenBranchesPopup { .. }])
        ));
        let ev_f = KeyEvent::new(KeyCode::Char('F'), KeyModifiers::SHIFT);
        assert!(matches!(
            route_dynamic_key(&ev_f, &state).as_deref(),
            Some([Action::RunGitOp(GitOp::Fetch)])
        ));

        // 4. Commit Diff: 'R' refreshes (does NOT rollback), while 'd' rolls back!
        state.active_tab = WorkspaceTab::Commit;
        state.focused_pane = PaneId::CommitDiffPreview;
        let actions_r_diff = route_dynamic_key(&ev_r, &state);
        assert!(matches!(
            actions_r_diff.as_deref(),
            Some([Action::RefreshAll])
        ));
        let ev_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
        let actions_d_diff = route_dynamic_key(&ev_d, &state);
        assert!(matches!(
            actions_d_diff.as_deref(),
            Some([Action::StageDiffRollbackSelection])
        ));

        // 4b. Ctrl+S submits commit in Commit view
        let ev_cs = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert!(matches!(
            route_dynamic_key(&ev_cs, &state).as_deref(),
            Some([Action::SubmitCommit { and_push: false }])
        ));

        // 5. Custom keymap: remap refresh to F5 via overlay (key_bindings mode)
        let mut custom_config = AppConfig::default();
        let ov: KeymapConfigOverlay = toml::from_str(
            r#"
[global]
key_bindings = [{ on = ["<F5>"], run = "refresh" }]
"#,
        )
        .unwrap();
        custom_config.keymap.merge_overlay(&ov);
        let state_custom = AppState::new_with_config(PathBuf::from("."), None, custom_config);

        let ev_f5 = KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE);
        let actions_f5 = route_dynamic_key(&ev_f5, &state_custom);
        assert!(matches!(actions_f5.as_deref(), Some([Action::RefreshAll])));

        // Pressing R does NOT refresh when replaced via key_bindings
        let actions_r = route_dynamic_key(&ev_r, &state_custom);
        assert!(actions_r.is_none());

        // Existing global bindings like 'q' are preserved
        let ev_q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        let actions_q = route_dynamic_key(&ev_q, &state_custom);
        assert!(matches!(actions_q.as_deref(), Some([Action::Quit])));
    }

    #[test]
    fn commit_editor_honors_dynamic_keymap_and_ignores_plain_keys() {
        let mut cfg = AppConfig::default();
        let ov: KeymapConfigOverlay = toml::from_str(
            r#"
[commit]
prepend_keymap = [
    { on = "<C-s>", run = "noop" },
    { on = "<F9>", run = "commit" },
]
"#,
        )
        .unwrap();
        cfg.keymap.merge_overlay(&ov);
        let mut state = AppState::new_with_config(PathBuf::from("."), None, cfg);
        state.active_tab = WorkspaceTab::Commit;
        state.focused_pane = PaneId::CommitMessageEditor;

        // Unbound Ctrl+S no longer triggers SubmitCommit
        let ev_cs = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert!(route_editor_dynamic_key(&ev_cs, &state).is_none());

        // Custom <F9> triggers SubmitCommit inside editor
        let ev_f9 = KeyEvent::new(KeyCode::F(9), KeyModifiers::NONE);
        assert!(matches!(
            route_editor_dynamic_key(&ev_f9, &state).as_deref(),
            Some([Action::SubmitCommit { and_push: false }])
        ));

        // Plain 'A' or 'q' must NOT fire inside editor
        let ev_upper_a = KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT);
        assert!(route_editor_dynamic_key(&ev_upper_a, &state).is_none());
        let ev_q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        assert!(route_editor_dynamic_key(&ev_q, &state).is_none());
    }

    #[test]
    fn help_rows_merge_aliases_and_filter_search() {
        let config = AppConfig::default();
        let state = AppState::new_with_config(PathBuf::from("."), None, config);
        let rows = build_help_rows(&state, "");
        assert!(matches!(rows.first(), Some(HelpRow::Section(_))));
        assert!(rows.iter().any(|r| matches!(
            r,
            HelpRow::Entry { keys, run: Some(run), .. } if *run == KeyAction::CursorDown && keys == "j / ↓"
        )));
        // Palette is available under advanced section and executable
        let palette_rows = build_help_rows(&state, "palette");
        assert!(palette_rows.iter().any(|r| matches!(
            r,
            HelpRow::Entry { run: Some(run), .. } if *run == KeyAction::Palette
        )));
    }

    #[test]
    fn console_default_navigation_and_context_help() {
        let mut state = AppState::new_with_config(PathBuf::from("."), None, AppConfig::default());
        state.active_tab = WorkspaceTab::Console;
        state.focused_pane = PaneId::ConsoleCommandList;

        let ev_j = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE);
        let ev_k = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE);
        let ev_down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        let ev_up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        let ev_g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE);
        let ev_upper_g = KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT);

        assert!(matches!(
            route_dynamic_key(&ev_j, &state).as_deref(),
            Some([Action::ScrollConsoleList(1)])
        ));
        assert!(matches!(
            route_dynamic_key(&ev_k, &state).as_deref(),
            Some([Action::ScrollConsoleList(-1)])
        ));
        assert!(matches!(
            route_dynamic_key(&ev_down, &state).as_deref(),
            Some([Action::ScrollConsoleList(1)])
        ));
        assert!(matches!(
            route_dynamic_key(&ev_up, &state).as_deref(),
            Some([Action::ScrollConsoleList(-1)])
        ));
        assert!(matches!(
            route_dynamic_key(&ev_upper_g, &state).as_deref(),
            Some([Action::SelectConsoleRow(usize::MAX)])
        ));
        assert!(matches!(
            route_dynamic_key(&ev_g, &state).as_deref(),
            Some([Action::SelectConsoleRow(0)])
        ));
        assert!(matches!(
            crate::input::route_terminal_event(
                &crossterm::event::Event::Key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE)),
                &state,
            )
            .as_slice(),
            [Action::ScrollConsoleList(10)]
        ));
        assert!(matches!(
            crate::input::route_terminal_event(
                &crossterm::event::Event::Key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE)),
                &state,
            )
            .as_slice(),
            [Action::ScrollConsoleList(-10)]
        ));

        let list_help = build_help_rows(&state, "");
        let list_ctx: Vec<&HelpRow> = list_help
            .iter()
            .skip(1)
            .take_while(|r| !matches!(r, HelpRow::Section(_)))
            .collect();
        assert!(list_ctx.iter().any(|r| matches!(
            r,
            HelpRow::Entry {
                run: Some(KeyAction::GitStatusProbe),
                ..
            }
        )));
        assert!(list_ctx.iter().any(|r| matches!(
            r,
            HelpRow::Entry {
                run: Some(KeyAction::CursorDown),
                ..
            }
        )));
        assert!(list_ctx.iter().any(|r| matches!(
            r,
            HelpRow::Entry {
                run: Some(KeyAction::GotoTop),
                ..
            }
        )));

        state.focused_pane = PaneId::ConsoleOutputDetail;
        assert!(matches!(
            route_dynamic_key(&ev_j, &state).as_deref(),
            Some([Action::ScrollConsoleOutput(1)])
        ));
        assert!(matches!(
            route_dynamic_key(&ev_k, &state).as_deref(),
            Some([Action::ScrollConsoleOutput(-1)])
        ));

        let detail_help = build_help_rows(&state, "");
        let detail_ctx: Vec<&HelpRow> = detail_help
            .iter()
            .skip(1)
            .take_while(|r| !matches!(r, HelpRow::Section(_)))
            .collect();
        assert!(!detail_ctx.iter().any(|r| matches!(
            r,
            HelpRow::Entry {
                run: Some(KeyAction::GitStatusProbe),
                ..
            }
        )));
        assert!(detail_ctx.iter().any(|r| matches!(
            r,
            HelpRow::Entry {
                run: Some(KeyAction::CursorDown),
                ..
            }
        )));
        assert!(detail_ctx.iter().any(|r| matches!(
            r,
            HelpRow::Entry {
                run: Some(KeyAction::PageDownHalf),
                ..
            }
        )));
        assert!(detail_ctx.iter().any(|r| matches!(
            r,
            HelpRow::Entry { keys, run: None, .. } if keys == "Esc"
        )));
    }

    #[test]
    fn zoomed_diff_routes_cursor_and_goto_to_diff_even_from_log_table_focus() {
        let mut state = AppState::new_with_config(PathBuf::from("."), None, AppConfig::default());
        state.active_tab = WorkspaceTab::Log;
        state.focused_pane = PaneId::LogCommitTable;
        state.log.details.diff.zoomed = true;

        let ev_j = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE);
        let ev_k = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE);
        let ev_g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE);
        let ev_upper_g = KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT);

        assert!(matches!(
            route_dynamic_key(&ev_j, &state).as_deref(),
            Some([Action::DiffScroll(crate::app::DiffScope::Log, 1)])
        ));
        assert!(matches!(
            route_dynamic_key(&ev_k, &state).as_deref(),
            Some([Action::DiffScroll(crate::app::DiffScope::Log, -1)])
        ));
        assert!(matches!(
            route_dynamic_key(&ev_upper_g, &state).as_deref(),
            Some([Action::DiffScroll(
                crate::app::DiffScope::Log,
                crate::app::SCROLL_GOTO_BOTTOM
            )])
        ));
        assert!(matches!(
            route_dynamic_key(&ev_g, &state).as_deref(),
            Some([Action::DiffScroll(
                crate::app::DiffScope::Log,
                crate::app::SCROLL_GOTO_TOP
            )])
        ));

        // Switching away from Log clears diff_zoomed and never hijacks the destination tab.
        state.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
        assert!(!state.log.details.diff.zoomed);
        assert!(matches!(
            route_dynamic_key(&ev_j, &state).as_deref(),
            Some([Action::ScrollCommitStage(1)])
        ));

        // Even if diff_zoomed is set directly while on another tab, it must not hijack routing.
        state.log.details.diff.zoomed = true;
        assert!(matches!(
            route_dynamic_key(&ev_j, &state).as_deref(),
            Some([Action::ScrollCommitStage(1)])
        ));
    }

    #[test]
    fn presets_have_zero_unintended_keymap_shadowing_conflicts() {
        use crate::config::{KeymapConfig, KeymapPreset};
        use crate::keymap::actions::check_scopes;

        let presets = [
            KeymapPreset::Default,
            KeymapPreset::Jetbrains,
            KeymapPreset::Vim,
        ];
        let contexts: &[(WorkspaceTab, PaneId, bool, bool)] = &[
            (WorkspaceTab::Log, PaneId::LogBranchesTree, false, false),
            (WorkspaceTab::Log, PaneId::LogCommitTable, false, false),
            (WorkspaceTab::Log, PaneId::LogChangesTree, false, false),
            (WorkspaceTab::Log, PaneId::LogDetailsDiff, false, false),
            (WorkspaceTab::Log, PaneId::LogDetailsDiff, true, false),
            (WorkspaceTab::Log, PaneId::LogDetailsDiff, true, true),
            (
                WorkspaceTab::Commit,
                PaneId::CommitChangesTree,
                false,
                false,
            ),
            (
                WorkspaceTab::Commit,
                PaneId::CommitDiffPreview,
                false,
                false,
            ),
            (WorkspaceTab::Stash, PaneId::StashList, false, false),
            (WorkspaceTab::Stash, PaneId::StashDiffPreview, false, false),
            (
                WorkspaceTab::Console,
                PaneId::ConsoleCommandList,
                false,
                false,
            ),
            (
                WorkspaceTab::Console,
                PaneId::ConsoleOutputDetail,
                false,
                false,
            ),
        ];

        for preset in &presets {
            for &(tab, pane, diff_preview, zoomed) in contexts {
                let mut cfg = AppConfig::load_defaults();
                cfg.keymap = KeymapConfig::for_preset(preset.clone());
                let mut state = AppState::new_with_config(PathBuf::from("."), None, cfg);
                state.active_tab = tab;
                state.focused_pane = pane;
                state.log.details.diff_preview = diff_preview;
                state.log.details.diff.zoomed = zoomed;

                let scopes = scopes_for_context(&state);
                let mut applicable_actions: Vec<KeyAction> = Vec::new();
                for &scope in &scopes {
                    for b in state.config.keymap.bindings_for(scope) {
                        if b.run.is_active()
                            && is_action_applicable(&b.run, &state)
                            && !applicable_actions.contains(&b.run)
                        {
                            applicable_actions.push(b.run.clone());
                        }
                    }
                }

                for action in &applicable_actions {
                    // Explicit intentional shadowing: in `vim`, `LogBranchesTree` binds `d` to
                    // `delete_branch` and `<C-d>` to `page_down_half` while `compare_or_diff` is a
                    // commit-table/changes operation.
                    if *preset == KeymapPreset::Vim
                        && pane == PaneId::LogBranchesTree
                        && *action == KeyAction::CompareOrDiff
                    {
                        continue;
                    }
                    let mut reachable = false;
                    for &scope in &scopes {
                        for b in state.config.keymap.bindings_for(scope) {
                            if b.run != *action {
                                continue;
                            }
                            let Some(seq) = b.parsed_seq() else {
                                continue;
                            };
                            let events: Vec<KeyEvent> = seq
                                .strokes
                                .iter()
                                .map(|st| {
                                    let mut mods = KeyModifiers::NONE;
                                    if st.ctrl {
                                        mods |= KeyModifiers::CONTROL;
                                    }
                                    if st.alt {
                                        mods |= KeyModifiers::ALT;
                                    }
                                    if st.shift {
                                        mods |= KeyModifiers::SHIFT;
                                    }
                                    KeyEvent::new(st.code, mods)
                                })
                                .collect();
                            if matches!(check_scopes(&events, &state), MatchResult::Exact(matched) if matched.run == *action)
                            {
                                reachable = true;
                                break;
                            }
                        }
                        if reachable {
                            break;
                        }
                    }
                    assert!(
                        reachable,
                        "action {action:?} is applicable but completely shadowed in preset={preset:?} tab={tab:?} pane={pane:?} diff_preview={diff_preview} zoomed={zoomed}"
                    );
                }
            }

            // Explicit regression assertions for P1-1 and P1-3 across all 3 presets.
            let mut cfg = AppConfig::load_defaults();
            cfg.keymap = KeymapConfig::for_preset(preset.clone());
            let mut state = AppState::new_with_config(PathBuf::from("."), None, cfg);

            // P1-1: CommitDiffPreview `c` resolves to FocusCommitMsg (not shadowed by CycleDiffContext).
            state.active_tab = WorkspaceTab::Commit;
            state.focused_pane = PaneId::CommitDiffPreview;
            let c_key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
            assert!(
                matches!(check_scopes(&[c_key], &state), MatchResult::Exact(b) if b.run == KeyAction::FocusCommitMsg),
                "CommitDiffPreview 'c' must resolve to FocusCommitMsg in {preset:?}"
            );

            // P1-3: LogDetailsDiff (diff_preview) and zoomed diff `m` resolve to ChooseParent.
            state.active_tab = WorkspaceTab::Log;
            state.focused_pane = PaneId::LogDetailsDiff;
            state.log.details.diff_preview = true;
            let key_m = KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE);
            assert!(
                matches!(check_scopes(&[key_m], &state), MatchResult::Exact(b) if b.run == KeyAction::ChooseParent),
                "LogDetailsDiff 'm' must resolve to ChooseParent in {preset:?}"
            );
            state.log.details.diff.zoomed = true;
            assert!(
                matches!(check_scopes(&[key_m], &state), MatchResult::Exact(b) if b.run == KeyAction::ChooseParent),
                "Zoomed diff 'm' must resolve to ChooseParent in {preset:?}"
            );

            // P2-03: LogChangesTree `y`/`p`/`l` resolve directly via [log_changes] without falling through to Global.
            state.active_tab = WorkspaceTab::Log;
            state.focused_pane = PaneId::LogChangesTree;
            state.log.details.diff_preview = false;
            state.log.details.diff.zoomed = false;
            assert!(
                matches!(
                    check_scopes(&[KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)], &state),
                    MatchResult::Exact(b) if b.run == KeyAction::CopyFilePath
                ),
                "LogChangesTree 'y' must resolve to CopyFilePath in {preset:?}"
            );
            assert!(
                matches!(
                    check_scopes(&[KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE)], &state),
                    MatchResult::Exact(b) if b.run == KeyAction::CopyFilePatch
                ),
                "LogChangesTree 'p' must resolve to CopyFilePatch in {preset:?}"
            );
            assert!(
                matches!(
                    check_scopes(&[KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE)], &state),
                    MatchResult::Exact(b) if b.run == KeyAction::CompareFileWithLocal
                ),
                "LogChangesTree 'l' must resolve to CompareFileWithLocal in {preset:?}"
            );
        }
    }

    #[test]
    fn copy_message_and_summary_no_selection_avoid_literal_placeholder_and_errors_emit_notice() {
        let mut state = AppState::new_with_config(PathBuf::from("."), None, AppConfig::default());
        state.i18n = std::sync::Arc::new(crate::i18n::I18n::load("en-US", None));
        let empty_snap = std::sync::Arc::new(jbgit_core::RepoSnapshot::default());
        state.repo_snapshot = Some(empty_snap);
        state.active_tab = WorkspaceTab::Log;
        state.focused_pane = PaneId::LogCommitTable;

        let msg_err = catalog::commit_copy_message(&state).unwrap_err();
        assert!(
            !msg_err.contains("{what}"),
            "unformatted placeholder: {msg_err}"
        );
        let sum_err = catalog::commit_copy_row_summary(&state).unwrap_err();
        assert!(
            !sum_err.contains("{what}"),
            "unformatted placeholder: {sum_err}"
        );

        // P2-2: Precondition errors from keyboard catalog actions must emit Action::Notice, not None.
        for action in [
            KeyAction::Checkout,
            KeyAction::Uncommit,
            KeyAction::Reword,
            KeyAction::DropCommit,
        ] {
            let emitted = execute_action(&action, &state);
            assert!(
                matches!(emitted.as_deref(), Some([Action::Notice(m)]) if !m.is_empty()),
                "expected Notice on precondition error for {action:?}, got {emitted:?}"
            );
        }
    }

    #[test]
    fn ctrl_backtick_and_tilde_match_with_or_without_shift_modifier() {
        let backtick = KeyStroke::parse("<C-`>").expect("parse <C-`>");
        let tilde = KeyStroke::parse("<C-~>").expect("parse <C-~>");
        assert!(backtick.matches(&KeyEvent::new(KeyCode::Char('`'), KeyModifiers::CONTROL)));
        assert!(backtick.matches(&KeyEvent::new(
            KeyCode::Char('`'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )));
        assert!(tilde.matches(&KeyEvent::new(KeyCode::Char('~'), KeyModifiers::CONTROL)));
        assert!(tilde.matches(&KeyEvent::new(
            KeyCode::Char('~'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )));
        assert!(!backtick.matches(&KeyEvent::new(KeyCode::Char('`'), KeyModifiers::NONE)));
        assert!(!tilde.matches(&KeyEvent::new(KeyCode::Char('~'), KeyModifiers::NONE)));
    }
}
