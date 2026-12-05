# Spec 17: Full Keyboard Reachability, Three-Tier Default Keymap & 27-Scope TOML Keybinding System

- **Feature Slug**: `17-toml-driven-keymap`
- **Baseline Commit**: `32ece56` (`fix(engine,tui): apply rustfmt and stabilize repo switcher filter test`)
- **Covered Commits**: `0e51f58` (`feat(tui,docs): make all UI actions and splitters fully keyboard-reachable`) + `HEAD` (`feat(tui,docs): redesign default keymap and make all 27 scopes TOML-driven`)

## Goal

1. Ensure every UI control, Commit/Ongoing action, filter chip, multi-select workflow, and pane/modal splitter in the TUI is 100% keyboard-reachable.
2. Redesign the `default` keymap preset into a clear, three-tier, zero-chord, single-key architecture that eliminates conflicting `z`/`g` two-key chords and avoids terminal/OS-conflicting modifier combinations.
3. Migrate **all** TUI keyboard routing and displayed key hints into `keymap.toml` / `keymaps/<preset>.toml` across 27 scopes—covering main workspace structural keys, splitter resizing, notifications, text/filter inputs, all secondary full-screen tool views, all popups/overlays, and all interactive dialogs—so changing any shortcut scheme requires editing **only TOML**, never Rust code.

## Requirements

- **R0. Full Keyboard Reachability for UI Actions & Splitters**
  - **Log Filter Bar & Empty Table**: Support full keyboard focus traversal across Log Filter Bar chips (`Tab`/`BackTab`/arrows in `[filter_bar]`), chip activation/clearing, and an empty-table Filter context menu fallback when the Log commit list has no matching rows.
  - **Commit Options & Ongoing Operations**: Make all Commit options (`toggle_hooks`, `toggle_allow_empty`, `toggle_author`, `undo_last_commit`, `toggle_commit_diff`, `stash_all_changes`) and Ongoing operations (`ongoing_continue`, `ongoing_skip`, `ongoing_abort`) reachable via shortcuts/menus/`?` command palette.
  - **Keyboard Multi-Select & BranchesPopup Settings**: Support keyboard multi-select (`toggle_stage_row_selection` / `toggle_branch_row_selection`, `extend_selection_down` / `extend_selection_up`, and `cancel` to clear) across `CommitChangesTree` and `LogBranchesTree`, plus keyboard access to the `BranchesPopup` display settings menu (`branches_popup_settings`).
  - **Splitter Resizing & Layout Reset**: Support keyboard splitter resizing (`resize_pane_left`, `resize_pane_right`, `resize_pane_up`, `resize_pane_down`) and layout reset (`reset_pane_layout`) across main workspace tabs and `FileHistory`/`Reflog` modals, with their final keybindings governed by R1–R4 (`keymap.toml`-driven without requiring terminal-conflicting `Alt+Shift+Arrows` or `z`-chords).

- **R1. Three-Tier Zero-Chord `default` Preset**
  - Remove all multi-key chords from workspace bindings in `default.toml` (including `z ...`, `g ...`, and `g g` — top-of-list is single `g`, bottom-of-list is `G`).
  - **Tier 1 (`[global]`)**: uppercase single keys for global repository actions (`B`, `F`, `L`, `P`, `U`, `R`, `O`, `W`, `C`, etc.).
  - **Tier 2 (local workspace scopes: `[log]`, `[log_changes]`, `[branch]`, `[commit]`, `[diff]`, `[stash]`, `[console]`)**: lowercase single keys only, except paired navigation bindings `G` (`goto_bottom`) and `N` (`diff_search_prev` / `speed_search_prev` where applicable).
  - **Tier 3 (low-frequency / secondary actions)**: surfaced via `.` context menu, `p` Log Presentation menu, and `?` command palette (`Tools & Diagnostics`).
  - Within every individual scope across all three presets (`default`, `jetbrains`, `vim`), there must be **zero duplicate `on` key sequences**.

- **R2. Terminal & OS Shortcut Safety in `default` Preset**
  - Default workspace bindings must avoid high-risk terminal/OS-intercepted combinations (no `Ctrl+Shift+*`, no `Alt+<letter/digit/Enter>` in `default` workspace scopes; retain `<C-c>` for `force_quit` and safe single-modifier editor/list shortcuts such as `<C-s>`, `<C-f>`, `<C-e>`, `<C-r>`, `<C-p>`, `<C-a>`).
  - The keymap engine itself must continue to support multi-key chords, Which-Key popups, and arbitrary modifiers for custom user TOML overlays and the `jetbrains` / `vim` presets.

- **R3. Full 27-Scope Keymap Engine (`KeymapConfig` & `KeymapScope`)**
  - Expand `KeymapScope` to 27 scopes:
    - **8 `WORKSPACE_SCOPES`**: `global`, `log`, `log_changes`, `commit`, `branch`, `diff`, `stash`, `console`.
    - **19 `MODAL_SCOPES`**: `notification`, `text_input`, `filter_bar`, `modal`, `file_history`, `annotate`, `reflog`, `tree_browser`, `apply_patch`, `conflict`, `branches_popup`, `branch_cleanup`, `worktrees`, `remotes`, `repo_switcher`, `push_dialog`, `dialog`, `rebase_todo`, `menu`.
  - Support `KeymapConfigOverlay` (`prepend_keymap`, `append_keymap`, `key_bindings`) and explicit `run = "noop"` unbinding (immediately stopping lookup rather than falling through to lower-priority scopes) across all 27 scopes.
  - Provide reusable lookup/hint APIs (`match_key_in_scopes`, `matches_action_in_scopes`, `hint_key`, `hint_keys_joined`), including bare-`Esc` fallback when a modified `Esc` (e.g. `Ctrl+Esc`, `Alt+Esc`) has no explicit binding unless stopped by `noop`.

- **R4. Eliminate Hardcoded Rust Key Routing**
  - Route all main workspace structural fallbacks (`force_quit`, `confirm`, `cancel`, `page_down`, `page_up`, `nav_left`, `nav_right`, `extend_selection_down/up`, `cursor_down_only/up_only`, `diff_scroll_left_fast/right_fast`, `goto_second_parent`, `diff_page_down`) and splitter resize/reset actions (both workspace and modal) through `KeymapConfig`.
  - Migrate `[notification]`, `[text_input]` (commit message/author editor, inline directory/conflict editors, diff search input, single-line & dialog text inputs), and `[filter_bar]` onto `KeymapConfig`.
  - Migrate all secondary tool views and popups (`FileHistory`, `Annotate`, `Reflog`, `TreeBrowser`, `ApplyPatch`, `Conflict` merge & queue, `BranchesPopup`, `BranchCleanup`, `Worktrees`, `Remotes`, `RepoSwitcher`, `PushDialog`, `Welcome`/`Clone`, `ContextMenu`, `ShortcutsHelp`, `CommitMessage`, `ThreeWayInspector`, `HookError`, `PalettePreview`, and list/revision pickers) onto `KeymapConfig`.
  - Migrate all interactive `Dialog` variants (`NewBranch`, `Merge`, `Pull`, `Rebase`, `StashPush`, `CreatePatch`, `RebaseTodo`, `Input`, `Choice`, `Message`, `Credential`, `Identity`) onto `KeymapConfig`.
  - **Explicitly Permitted Non-Shortcut Mechanisms in Rust**:
    1. Plain printable character insertion (`Char(c)` without `CONTROL`/`ALT` when unmatched) in editable text/search inputs.
    2. Runtime data-driven item mnemonics and `1..=9` candidate selection indices (guarded by `!is_plain_char` or input-mode precedence so single-letter modal/dialog bindings never steal typed characters or menu mnemonics).

- **R5. Auto-Discovered Command Palette (`?`)**
  - Replace the static `ADVANCED_TOOL_ACTIONS` whitelist with dynamic `catalog::advanced_tool_actions(&KeymapConfig)` (`ALWAYS_IN_ADVANCED_TOOLS` plus any `KeyAction::is_workspace_command()` currently unbound in `WORKSPACE_SCOPES`), so unbinding any workspace command in TOML via `run = "noop"` automatically surfaces it under `?` → `Tools & Diagnostics`.
  - Expose all 19 `MODAL_SCOPES` in `build_help_rows` (ordered after workspace sections when browsing and after workspace items when searching, preserving workspace deduplication and ranking precedence).

- **R6. Dynamic Key Hints & i18n Parity**
  - Dynamically format hints from `KeymapConfig` instead of hardcoding literal key strings in:
    - Workspace structural hints (`filter_editing_hints`, `filter_bar_nav_hints`, `branch_speed_search_hints`, `commit_editor_structural_hints`, `normal_structural_hints`).
    - Notification header hints (`view.header.notification_hint`, `notification_dismiss_hint`).
    - Log Changes empty affected-filter prompt (`view.log_details.no_affected_changes`).
    - Context menu dynamic shortcut hints (including `Annotate` and `FileHistory` menus).
    - Modal footer hints (`help.footer_hint`, `view.worktrees.hint`, `view.remotes.hint`, `view.reflog.footer_hint`, `view.file_history.footer_hint`, `view.file_history.selection_footer_hint`, `view.annotate.footer_hint`, `view.annotate.footer_hint_visual`).
  - Maintain strict key and `{placeholder}` parity across `en-US.toml` and `zh-CN.toml`.

- **R7. Preset Compatibility**
  - Preserve `jetbrains` and `vim` preset keymaps and existing user workflows without regressions.

- **R8. Documentation Synchronization**
  - Update `README.md`, `crates/jbgit-tui/src/config/defaults/jbgit.default.toml`, and `docs/manual.md` to document the three-tier `default` preset, all 27 keymap scopes, and exact `run` action names matching `default.toml`.

- **R9. Verification & Regression Guardrail Tests**
  - Update existing tests affected by the new `default` keymap layout cleanly without weakening assertions.
  - Add automated guardrail tests proving:
    1. Three-tier zero-chord and modifier-safety invariants on `default`.
    2. Unbinding a workspace command via `run = "noop"` automatically promotes it into `catalog::advanced_tool_actions(&cfg)` and `?` Help.
    3. Applying a pure-TOML `KeymapConfigOverlay` remaps `[global]`, `[notification]`, `[text_input]`, `[filter_bar]`, `[modal]`, secondary tool views (`[worktrees]`, `[remotes]`, `[file_history]`, `[annotate]`, `[reflog]`, `[tree_browser]`, `[conflict]`), and dialogs (`[dialog]`, `[rebase_todo]`) end-to-end—and updates rendered/structural hints dynamically—with zero Rust edits and zero `KeyAction::Unknown`.

## Non-Goals (Out of Scope)

- Modifying Git domain logic or background worker behavior in `jbgit-core` or `jbgit-engine`.
- Adding an interactive in-app GUI keymap editor (customization remains TOML-based).
- Removing multi-key chord or Which-Key support from custom TOML overlays or other presets.

## Verification Criteria

- `cargo fmt --check` exits `0`.
- `cargo clippy --workspace --all-targets -- -D warnings` exits `0` with zero warnings.
- `cargo test --workspace` exits `0` with zero failures.
