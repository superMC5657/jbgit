//! Library surface for `jbgit-tui`, exposing configuration, i18n, keymaps,
//! terminal guard, and the deterministic [`session::TuiSession`] turn driver.

pub(crate) mod app;
mod branch_cleanup;
mod branches_popup;
pub mod config;
mod console_workbench;
mod dialogs;
mod diff_session;
mod external_editor;
pub mod graph;
mod hit_test;
pub mod i18n;
mod input;
mod input_stage;
pub mod keymap;
mod log_view;
mod menus;
mod nav;
mod patch_view;
mod remotes_view;
pub mod repo_lifecycle;
mod repo_switcher;
pub mod self_update;
pub mod session;
mod stage_view;
mod stash_view;
pub mod syntax;
pub mod terminal;
#[cfg(test)]
mod tests;
mod text_wrap;
mod theme;
mod tree_browser;
mod views;
mod widgets;
mod worktrees_view;

pub use app::{Action, AppState, Effect, UiAsyncEvent};
pub use session::{
    MAX_COALESCE_EVENTS, ProdHost, RepoSession, SessionHost, SessionInput, TestHost, TuiSession,
    TurnReport, UNBIND_WRITE_TIMEOUT, coalesce_effects, collapse_ready_resizes,
    init_engine_and_session, poll_stream_ready, recv_engine, spawn_wezterm_cell_probe,
};

/// Format CLI output only. Keep the original path for filesystem operations.
pub fn cli_path(path: &std::path::Path) -> String {
    #[cfg(windows)]
    {
        let native = path.to_string_lossy().replace('/', "\\");
        jbgit_engine::probe::strip_verbatim_prefix_str(&native).unwrap_or(native)
    }
    #[cfg(not(windows))]
    path.display().to_string()
}
