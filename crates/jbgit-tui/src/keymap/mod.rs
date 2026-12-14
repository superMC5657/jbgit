//! Dynamic keymap parser, typed actions, sequence matcher, Which-Key completions,
//! and searchable/executable command-help builder.

pub mod actions;
pub mod catalog;
pub mod help;
pub mod hint_args;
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
pub use hint_args::HintArgs;

pub const KEY_CHORD_WINDOW: Duration = Duration::from_millis(1200);

/// Single source of truth for every named [`KeyAction`]: its variant, the TOML
/// `run = "..."` name and, optionally, the i18n key of its footer pill label.
/// Adding an action is a one-line change here; `parse`, `as_str`, `all_active`
/// and `footer_pill_key` are generated from this table.
macro_rules! define_key_actions {
    ($( $variant:ident => $name:literal $(, pill = $pill:literal)? ;)+) => {
        /// Typed keymap action identifiers replacing raw string dispatch.
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub enum KeyAction {
            $($variant,)+
            Unknown(String),
        }

        impl KeyAction {
            pub fn parse(s: &str) -> Self {
                match s.trim() {
                    $($name => Self::$variant,)+
                    other => Self::Unknown(other.to_string()),
                }
            }

            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $name,)+
                    Self::Unknown(s) => s.as_str(),
                }
            }

            /// Every named action except `Noop`, in declaration order.
            pub(crate) fn all_active() -> Vec<Self> {
                [$(Self::$variant),+]
                    .into_iter()
                    .filter(|a| *a != Self::Noop)
                    .collect()
            }

            /// Returns the default i18n key for this action's footer pill label, if any.
            pub fn footer_pill_key(&self) -> Option<&'static str> {
                match self {
                    $(Self::$variant => define_key_actions!(@pill $($pill)?),)+
                    Self::Unknown(_) => None,
                }
            }
        }
    };
    (@pill $pill:literal) => {
        Some($pill)
    };
    (@pill) => {
        None
    };
}

define_key_actions! {
    Noop => "noop";
    Quit => "quit", pill = "view.footer.pill.quit";
    Help => "help", pill = "view.footer.pill.help";
    ContextMenu => "context_menu", pill = "view.footer.pill.menu";
    Refresh => "refresh", pill = "view.footer.pill.refresh";
    TabCommit => "tab_commit", pill = "view.footer.pill.tab_commit";
    TabLog => "tab_log", pill = "view.footer.pill.tab_log";
    TabBranches => "tab_branches", pill = "view.footer.pill.tab_branches";
    TabStash => "tab_stash", pill = "view.footer.pill.tab_stash";
    TabConsole => "tab_console", pill = "view.footer.pill.tab_console";
    FocusNext => "focus_next", pill = "view.footer.pill.focus_next";
    FocusPrev => "focus_prev", pill = "view.footer.pill.focus_prev";
    ToggleBranchesPopup => "toggle_branches_popup", pill = "view.footer.pill.branches";
    ToggleBranchesPane => "toggle_branches_pane", pill = "view.footer.pill.branches_pane";
    GitFetch => "git_fetch", pill = "view.footer.pill.fetch";
    GitPull => "git_pull", pill = "view.footer.pill.pull";
    GitPullDialog => "git_pull_dialog", pill = "view.footer.pill.pull_dialog";
    GitRebaseDialog => "git_rebase_dialog", pill = "view.footer.pill.rebase_dialog";
    GitPush => "git_push", pill = "view.footer.pill.push";
    UpdateProject => "update_project", pill = "view.footer.pill.update_project";
    ConfigureRemotes => "configure_remotes", pill = "view.footer.pill.configure_remotes";
    SwitchRepository => "switch_repository", pill = "view.footer.pill.switch_repository";
    CloneRepository => "clone_repository", pill = "view.footer.pill.clone_repository";
    Worktrees => "worktrees", pill = "view.footer.pill.worktrees";
    ResolveConflicts => "resolve_conflicts", pill = "view.footer.pill.resolve_conflicts";
    UpdateSubmodules => "update_submodules", pill = "view.footer.pill.update_submodules";
    Unshallow => "unshallow", pill = "view.footer.pill.unshallow";
    LogLoadMore => "log_load_more", pill = "view.footer.pill.log_load_more";
    BisectGood => "bisect_good", pill = "view.footer.pill.bisect_good";
    BisectBad => "bisect_bad", pill = "view.footer.pill.bisect_bad";
    BisectSkip => "bisect_skip", pill = "view.footer.pill.bisect_skip";
    BisectReset => "bisect_reset", pill = "view.footer.pill.bisect_reset";
    CycleGpgSign => "cycle_gpg_sign", pill = "view.footer.pill.cycle_gpg_sign";
    Palette => "palette", pill = "view.footer.pill.palette";
    ToggleGlyphMode => "toggle_glyph_mode", pill = "view.footer.pill.glyph_mode";
    CycleGraphRenderer => "cycle_graph_renderer", pill = "view.footer.pill.graph_renderer";
    GitStatusProbe => "git_status_probe", pill = "view.footer.pill.status_probe";
    GotoRevision => "goto_revision", pill = "view.footer.pill.goto";
    CursorDown => "cursor_down", pill = "view.footer.pill.cursor_down";
    CursorUp => "cursor_up", pill = "view.footer.pill.cursor_up";
    GotoTop => "goto_top", pill = "view.footer.pill.goto_top";
    GotoBottom => "goto_bottom", pill = "view.footer.pill.goto_bottom";
    PageDownHalf => "page_down_half", pill = "view.footer.pill.page_down_half";
    PageUpHalf => "page_up_half", pill = "view.footer.pill.page_up_half";
    CompareOrDiff => "compare_or_diff", pill = "view.footer.pill.diff";
    CompareVersions => "compare_versions", pill = "view.footer.pill.diff";
    SwapCompareDirection => "swap_compare_direction", pill = "view.footer.pill.swap_compare";
    ToggleLogRowSelection => "toggle_log_row_selection", pill = "view.footer.pill.select_row";
    ToggleOnlyAffectedChanges => "toggle_only_affected_changes", pill = "view.footer.pill.only_affected";
    ToggleNoMerges => "toggle_no_merges", pill = "view.footer.pill.no_merges";
    ToggleLinearBek => "toggle_linear_bek", pill = "view.footer.pill.linear_bek";
    LogSpeedSearch => "log_speed_search", pill = "view.footer.pill.speed_search";
    MaximizeCommitMessage => "maximize_commit_message", pill = "view.footer.pill.maximize_msg";
    OpenReflog => "open_reflog", pill = "view.footer.pill.reflog";
    CopyHash => "copy_hash", pill = "view.footer.pill.copy_hash";
    CopyCommitMessage => "copy_commit_message", pill = "view.footer.pill.copy_message";
    CopyRowSummary => "copy_row_summary", pill = "view.footer.pill.copy_summary";
    CopyFilePath => "copy_file_path", pill = "view.footer.pill.copy_file_path";
    CopyFilePatch => "copy_file_patch", pill = "view.footer.pill.copy_file_patch";
    CompareFileWithLocal => "compare_file_with_local", pill = "view.footer.pill.compare_file_with_local";
    Checkout => "checkout", pill = "view.footer.pill.checkout";
    NewBranch => "new_branch", pill = "view.footer.pill.new_branch";
    ChooseParent => "choose_parent", pill = "view.footer.pill.parent";
    FocusFilter => "focus_filter", pill = "view.footer.pill.filter";
    FileHistory => "file_history", pill = "view.footer.pill.file_history";
    Annotate => "annotate", pill = "view.footer.pill.annotate";
    Uncommit => "uncommit", pill = "view.footer.pill.uncommit";
    Reword => "reword", pill = "view.footer.pill.reword";
    DropCommit => "drop_commit", pill = "view.footer.pill.drop_commit";
    BranchSearch => "branch_search", pill = "view.footer.pill.search";
    ToggleFavorite => "toggle_favorite", pill = "view.footer.pill.favorite";
    RenameBranch => "rename_branch", pill = "view.footer.pill.rename";
    DeleteBranch => "delete_branch", pill = "view.footer.pill.delete";
    NavigateBranch => "navigate_branch", pill = "view.footer.pill.navigate_branch";
    FocusCommitMsg => "focus_commit_msg", pill = "view.footer.pill.msg";
    ToggleStage => "toggle_stage", pill = "view.footer.pill.stage";
    StageSelection => "stage_selection", pill = "view.footer.pill.stage";
    UnstageSelection => "unstage_selection", pill = "view.footer.pill.unstage";
    Commit => "commit", pill = "view.footer.pill.commit";
    CommitAndPush => "commit_and_push", pill = "view.footer.pill.commit_push";
    ToggleAmend => "toggle_amend", pill = "view.footer.pill.amend";
    ToggleSignoff => "toggle_signoff", pill = "view.footer.pill.signoff";
    CommitHistory => "commit_history", pill = "view.footer.pill.history";
    SelectAll => "select_all", pill = "view.footer.pill.select_all";
    DiscardChanges => "discard_changes", pill = "view.footer.pill.discard";
    ToggleGroup => "toggle_group", pill = "view.footer.pill.group";
    EditFile => "edit_file", pill = "view.footer.pill.edit";
    ToggleVisual => "toggle_visual", pill = "view.footer.pill.visual";
    RollbackSelection => "rollback_selection", pill = "view.footer.pill.rollback";
    UndoRollback => "undo_rollback", pill = "view.footer.pill.undo_rollback";
    SwitchDiffSide => "switch_diff_side", pill = "view.footer.pill.switch_side";
    ThreeWayInspector => "three_way_inspector", pill = "view.footer.pill.three_way";
    PrevHunk => "prev_hunk", pill = "view.footer.pill.prev_hunk";
    NextHunk => "next_hunk", pill = "view.footer.pill.next_hunk";
    PrevFile => "prev_file", pill = "view.footer.pill.prev_file";
    NextFile => "next_file", pill = "view.footer.pill.next_file";
    PrevCommit => "prev_commit", pill = "view.footer.pill.prev_commit";
    NextCommit => "next_commit", pill = "view.footer.pill.next_commit";
    ToggleSideBySide => "toggle_side_by_side", pill = "view.footer.pill.side_by_side";
    CycleDiffContext => "cycle_diff_context", pill = "view.footer.pill.context";
    CycleDiffWhitespace => "cycle_diff_whitespace", pill = "view.footer.pill.whitespace";
    ToggleDiffSoftWrap => "toggle_diff_soft_wrap", pill = "view.footer.pill.soft_wrap";
    DiffScrollLeft => "diff_scroll_left", pill = "view.footer.pill.scroll_left";
    DiffScrollRight => "diff_scroll_right", pill = "view.footer.pill.scroll_right";
    DiffSearch => "diff_search", pill = "view.footer.pill.search";
    DiffSearchNext => "diff_search_next", pill = "view.footer.pill.search_next";
    DiffSearchPrev => "diff_search_prev", pill = "view.footer.pill.search_prev";
    CycleDiffDock => "cycle_diff_dock", pill = "view.footer.pill.dock";
    ZoomDiff => "zoom_diff", pill = "view.footer.pill.zoom";
    StashNew => "stash_new", pill = "view.footer.pill.stash_new";
    StashApply => "stash_apply", pill = "view.footer.pill.stash_apply";
    StashPop => "stash_pop", pill = "view.footer.pill.pop";
    StashDrop => "stash_drop", pill = "view.footer.pill.drop";
    StashBranch => "stash_branch", pill = "view.footer.pill.new_branch";
    StashClear => "stash_clear", pill = "view.footer.pill.stash_clear";
    ApplyPatch => "apply_patch", pill = "view.footer.pill.apply_patch";
    ApplyPatchClipboard => "apply_patch_clipboard", pill = "view.footer.pill.apply_patch";
    BrowseRevision => "browse_revision", pill = "view.footer.pill.browse_revision";
    CollapseLinearBranch => "collapse_linear_branch", pill = "view.footer.pill.collapse";
    ExpandLinearBranch => "expand_linear_branch", pill = "view.footer.pill.expand";
    CollapseAllLinearBranches => "collapse_all_linear_branches", pill = "view.footer.pill.collapse_all";
    ExpandAllLinearBranches => "expand_all_linear_branches", pill = "view.footer.pill.expand_all";
    NavLogBack => "nav_log_back", pill = "view.footer.pill.nav_log_back";
    NavLogForward => "nav_log_forward", pill = "view.footer.pill.nav_log_forward";
    ToggleBranchCompareTreeDiff => "toggle_branch_compare_tree_diff", pill = "view.footer.pill.branch_compare_tree_diff";
    ChangesExpandAll => "changes_expand_all", pill = "view.footer.pill.expand_all";
    ChangesCollapseAll => "changes_collapse_all", pill = "view.footer.pill.collapse_all";
    EditCommitMessageExternal => "edit_commit_message_external", pill = "view.footer.pill.edit";
    FilterBranch => "filter_branch", pill = "view.footer.pill.filter_branch";
    FilterUser => "filter_user", pill = "view.footer.pill.filter_user";
    FilterDate => "filter_date", pill = "view.footer.pill.filter_date";
    FilterPaths => "filter_paths", pill = "view.footer.pill.filter_paths";
    ClearLogFilters => "clear_log_filters", pill = "view.footer.pill.clear_filters";
    OpenPresentationMenu => "open_presentation_menu", pill = "view.footer.pill.presentation";
    ToggleHooks => "toggle_hooks", pill = "view.footer.pill.hooks";
    ToggleAllowEmpty => "toggle_allow_empty", pill = "view.footer.pill.allow_empty";
    ToggleAuthor => "toggle_author", pill = "view.footer.pill.author";
    UndoLastCommit => "undo_last_commit", pill = "view.footer.pill.undo_commit";
    ToggleStageRowSelection => "toggle_stage_row_selection";
    ToggleBranchRowSelection => "toggle_branch_row_selection";
    ResizePaneLeft => "resize_pane_left", pill = "view.footer.pill.resize_left";
    ResizePaneRight => "resize_pane_right", pill = "view.footer.pill.resize_right";
    ResizePaneUp => "resize_pane_up", pill = "view.footer.pill.resize_up";
    ResizePaneDown => "resize_pane_down", pill = "view.footer.pill.resize_down";
    ResetPaneLayout => "reset_pane_layout", pill = "view.footer.pill.reset_layout";
    StashAllChanges => "stash_all_changes", pill = "view.footer.pill.stash_new";
    ToggleCommitDiff => "toggle_commit_diff", pill = "view.footer.pill.diff_toggle";
    OngoingContinue => "ongoing_continue", pill = "view.footer.pill.ongoing_continue";
    OngoingSkip => "ongoing_skip", pill = "view.footer.pill.ongoing_skip";
    OngoingAbort => "ongoing_abort", pill = "view.footer.pill.ongoing_abort";
    // ── Workspace structural & global ──
    ForceQuit => "force_quit";
    NotificationActivate => "notification_activate";
    NotificationDismiss => "notification_dismiss";
    Confirm => "confirm";
    Cancel => "cancel";
    PageDown => "page_down";
    PageUp => "page_up";
    NavLeft => "nav_left";
    NavRight => "nav_right";
    ExtendSelectionDown => "extend_selection_down";
    ExtendSelectionUp => "extend_selection_up";
    CursorDownOnly => "cursor_down_only";
    CursorUpOnly => "cursor_up_only";
    DiffScrollLeftFast => "diff_scroll_left_fast";
    DiffScrollRightFast => "diff_scroll_right_fast";
    GotoParent => "goto_parent";
    GotoChild => "goto_child";
    GotoSecondParent => "goto_second_parent";
    DiffPageDown => "diff_page_down";
    // ── Shared text input primitives (`[text_input]`) ──
    TextConfirm => "text_confirm";
    TextCancel => "text_cancel";
    TextSubmit => "text_submit";
    TextNewline => "text_newline";
    TextBackspace => "text_backspace";
    TextDelete => "text_delete";
    TextDeleteWord => "text_delete_word";
    TextClearLine => "text_clear_line";
    TextSelectAll => "text_select_all";
    TextUndo => "text_undo";
    TextRedo => "text_redo";
    TextReformat => "text_reformat";
    TextComplete => "text_complete";
    TextMoveLeft => "text_move_left";
    TextMoveRight => "text_move_right";
    TextMoveUp => "text_move_up";
    TextMoveDown => "text_move_down";
    TextMoveHome => "text_move_home";
    TextMoveEnd => "text_move_end";
    TextToggleMask => "text_toggle_mask";
    // ── Filter bar & speed search (`[filter_bar]`) ──
    FilterToggleRegex => "filter_toggle_regex";
    FilterToggleCase => "filter_toggle_case";
    FilterBarBlur => "filter_bar_blur";
    FilterBarClear => "filter_bar_clear";
    SpeedSearchNext => "speed_search_next";
    SpeedSearchPrev => "speed_search_prev";
    // ── Shared modal base (`[modal]`) ──
    ModalClose => "modal_close";
    ModalToggle => "modal_toggle";
    ModalActionAlt => "modal_action_alt";
    ScrollPreviewDown => "scroll_preview_down";
    ScrollPreviewUp => "scroll_preview_up";
    // ── File History (`[file_history]`) ──
    FhToggleMarkAnchor => "fh_toggle_mark_anchor";
    FhCycleBranchScope => "fh_cycle_branch_scope";
    FhLoadMore => "fh_load_more";
    FhToggleDetails => "fh_toggle_details";
    FhToggleAffected => "fh_toggle_affected";
    FhViewRepoVersion => "fh_view_repo_version";
    FhGetVersion => "fh_get_version";
    FhToggleFollow => "fh_toggle_follow";
    // ── Annotate (`[annotate]`) ──
    AnnotateGotoLine => "annotate_goto_line";
    AnnotateNavBack => "annotate_nav_back";
    AnnotateSelectionHistory => "annotate_selection_history";
    AnnotatePreviousRev => "annotate_previous_rev";
    AnnotateThisRev => "annotate_this_rev";
    AnnotateToggleDiff => "annotate_toggle_diff";
    AnnotateToggleDetails => "annotate_toggle_details";
    AnnotateIgnoreWhitespace => "annotate_ignore_whitespace";
    AnnotateDetectMoves => "annotate_detect_moves";
    AnnotateToggleDateMode => "annotate_toggle_date_mode";
    AnnotateCycleColorMode => "annotate_cycle_color_mode";
    // ── Reflog (`[reflog]`) ──
    ReflogCherryPick => "reflog_cherry_pick";
    ReflogReset => "reflog_reset";
    ReflogLoadMore => "reflog_load_more";
    ReflogJumpInLog => "reflog_jump_in_log";
    // ── Tree Browser (`[tree_browser]`) ──
    TreeSearch => "tree_search";
    TreeGetVersion => "tree_get_version";
    TreeCopyContent => "tree_copy_content";
    TreeExport => "tree_export";
    // ── Apply Patch (`[apply_patch]`) ──
    PatchApply => "patch_apply";
    PatchTogglePreview => "patch_toggle_preview";
    PatchToggleReverse => "patch_toggle_reverse";
    PatchStripInc => "patch_strip_inc";
    PatchStripDec => "patch_strip_dec";
    PatchEditDir => "patch_edit_dir";
    PatchCycleMode => "patch_cycle_mode";
    PatchModeWorkingTree => "patch_mode_working_tree";
    PatchModeIndex => "patch_mode_index";
    PatchModeThreeWay => "patch_mode_three_way";
    // ── Conflict Merge & Queue (`[conflict]`) ──
    ConflictSaveStage => "conflict_save_stage";
    ConflictNextBlock => "conflict_next_block";
    ConflictPrevBlock => "conflict_prev_block";
    ConflictAutoResolve => "conflict_auto_resolve";
    ConflictToggleBase => "conflict_toggle_base";
    ConflictChooseOurs => "conflict_choose_ours";
    ConflictChooseTheirs => "conflict_choose_theirs";
    ConflictChooseBoth => "conflict_choose_both";
    ConflictChooseNeither => "conflict_choose_neither";
    ConflictChooseUnresolved => "conflict_choose_unresolved";
    ConflictInlineEdit => "conflict_inline_edit";
    ConflictAcceptAllOurs => "conflict_accept_all_ours";
    ConflictAcceptAllTheirs => "conflict_accept_all_theirs";
    ConflictMergetool => "conflict_mergetool";
    ConflictExternalMergetool => "conflict_external_mergetool";
    ConflictRevertResolved => "conflict_revert_resolved";
    // ── Branches Popup / Cleanup / Worktrees / Remotes / RepoSwitcher / PushDialog ──
    BranchesPopupFetch => "branches_popup_fetch";
    BranchesPopupSettings => "branches_popup_settings";
    BranchCleanupCycleBase => "branch_cleanup_cycle_base";
    BranchCleanupDelete => "branch_cleanup_delete";
    WorktreeNew => "worktree_new";
    WorktreeToggleLock => "worktree_toggle_lock";
    WorktreeRemove => "worktree_remove";
    WorktreePrune => "worktree_prune";
    RemoteAdd => "remote_add";
    RemoteRename => "remote_rename";
    RemoteEditUrl => "remote_edit_url";
    RemoteEditPushUrl => "remote_edit_push_url";
    RemoteRemove => "remote_remove";
    RepoOpenPath => "repo_open_path";
    RepoForgetRecent => "repo_forget_recent";
    PushEditTarget => "push_edit_target";
    PushCycleRemote => "push_cycle_remote";
    PushDefineRemote => "push_define_remote";
    PushCycleTags => "push_cycle_tags";
    PushCycleForce => "push_cycle_force";
    PushToggleUpstream => "push_toggle_upstream";
    PushToggleNoVerify => "push_toggle_no_verify";
    PushToggleDiff => "push_toggle_diff";
    PushConfirm => "push_confirm";
    // ── Welcome / Menu / Dialogs ──
    WelcomeInit => "welcome_init";
    WelcomeClone => "welcome_clone";
    WelcomeOpen => "welcome_open";
    MenuDeleteShortcut => "menu_delete_shortcut";
    DialogToggleSecondary => "dialog_toggle_secondary";
    DialogFetch => "dialog_fetch";
    DialogConfirmYes => "dialog_confirm_yes";
    DialogConfirmNo => "dialog_confirm_no";
    DialogOptCheckout => "dialog_opt_checkout";
    DialogOptOverwrite => "dialog_opt_overwrite";
    DialogOptTrack => "dialog_opt_track";
    DialogOptUntracked => "dialog_opt_untracked";
    DialogOptKeepIndex => "dialog_opt_keep_index";
    DialogPatchToFile => "dialog_patch_to_file";
    DialogPatchToClipboard => "dialog_patch_to_clipboard";
    DialogPatchReverse => "dialog_patch_reverse";
    RebaseMoveUp => "rebase_move_up";
    RebaseMoveDown => "rebase_move_down";
    RebaseToggleNoVerify => "rebase_toggle_no_verify";
    RebaseToggleDiff => "rebase_toggle_diff";
    RebaseCycleAction => "rebase_cycle_action";
    RebasePick => "rebase_pick";
    RebaseReword => "rebase_reword";
    RebaseEdit => "rebase_edit";
    RebaseSquash => "rebase_squash";
    RebaseFixup => "rebase_fixup";
    RebaseDrop => "rebase_drop";
}

impl KeyAction {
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
                | Self::GotoParent
                | Self::GotoChild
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

    pub(crate) fn as_event(&self) -> KeyEvent {
        let mut modifiers = KeyModifiers::NONE;
        modifiers.set(KeyModifiers::CONTROL, self.ctrl);
        modifiers.set(KeyModifiers::ALT, self.alt);
        modifiers.set(KeyModifiers::SHIFT, self.shift);
        KeyEvent::new(self.code, modifiers)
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
