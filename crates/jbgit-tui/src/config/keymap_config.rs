use std::fmt;
use std::sync::OnceLock;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::keymap::KeyAction;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum KeymapPreset {
    #[default]
    Default,
    Jetbrains,
    Vim,
    Custom(String),
}

impl KeymapPreset {
    pub(super) fn embedded_toml(&self) -> Option<&'static str> {
        match self {
            Self::Jetbrains => Some(crate::config::BUILTIN_KEYMAP_JETBRAINS_TOML),
            Self::Vim => Some(crate::config::BUILTIN_KEYMAP_VIM_TOML),
            Self::Default | Self::Custom(_) => None,
        }
    }

    pub fn parse(s: &str) -> Self {
        let trimmed = s.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "" | "default" | "minimal" => Self::Default,
            "jetbrains" | "idea" => Self::Jetbrains,
            "vim" | "lazygit" => Self::Vim,
            _ => Self::Custom(trimmed.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Default => "default",
            Self::Jetbrains => "jetbrains",
            Self::Vim => "vim",
            Self::Custom(s) => s.as_str(),
        }
    }
}

impl Serialize for KeymapPreset {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for KeymapPreset {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::parse(&s))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeymapScope {
    Global,
    Log,
    LogChanges,
    Commit,
    Branch,
    Diff,
    Stash,
    Console,
    Notification,
    TextInput,
    FilterBar,
    Modal,
    FileHistory,
    Annotate,
    Reflog,
    TreeBrowser,
    ApplyPatch,
    Conflict,
    BranchesPopup,
    BranchCleanup,
    Worktrees,
    Remotes,
    RepoSwitcher,
    PushDialog,
    Dialog,
    RebaseTodo,
    Menu,
}

impl KeymapScope {
    pub const WORKSPACE_SCOPES: [Self; 8] = [
        Self::Global,
        Self::Log,
        Self::LogChanges,
        Self::Commit,
        Self::Branch,
        Self::Diff,
        Self::Stash,
        Self::Console,
    ];

    pub const MODAL_SCOPES: [Self; 19] = [
        Self::Notification,
        Self::TextInput,
        Self::FilterBar,
        Self::Modal,
        Self::FileHistory,
        Self::Annotate,
        Self::Reflog,
        Self::TreeBrowser,
        Self::ApplyPatch,
        Self::Conflict,
        Self::BranchesPopup,
        Self::BranchCleanup,
        Self::Worktrees,
        Self::Remotes,
        Self::RepoSwitcher,
        Self::PushDialog,
        Self::Dialog,
        Self::RebaseTodo,
        Self::Menu,
    ];

    pub const ALL: [Self; 27] = [
        Self::Global,
        Self::Log,
        Self::LogChanges,
        Self::Commit,
        Self::Branch,
        Self::Diff,
        Self::Stash,
        Self::Console,
        Self::Notification,
        Self::TextInput,
        Self::FilterBar,
        Self::Modal,
        Self::FileHistory,
        Self::Annotate,
        Self::Reflog,
        Self::TreeBrowser,
        Self::ApplyPatch,
        Self::Conflict,
        Self::BranchesPopup,
        Self::BranchCleanup,
        Self::Worktrees,
        Self::Remotes,
        Self::RepoSwitcher,
        Self::PushDialog,
        Self::Dialog,
        Self::RebaseTodo,
        Self::Menu,
    ];
}

fn deserialize_key_seq<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }

    match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(s) => Ok(vec![s]),
        OneOrMany::Many(v) => Ok(v),
    }
}

fn default_footer_max_lines() -> u16 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeymapConfig {
    #[serde(default)]
    pub preset: KeymapPreset,
    #[serde(default)]
    pub tree_speed_search: bool,
    #[serde(default = "default_footer_max_lines")]
    pub footer_max_lines: u16,
    #[serde(default)]
    pub global: KeyBindingsList,
    #[serde(default)]
    pub log: KeyBindingsList,
    #[serde(default)]
    pub log_changes: KeyBindingsList,
    #[serde(default)]
    pub commit: KeyBindingsList,
    #[serde(default)]
    pub branch: KeyBindingsList,
    #[serde(default)]
    pub diff: KeyBindingsList,
    #[serde(default)]
    pub stash: KeyBindingsList,
    #[serde(default)]
    pub console: KeyBindingsList,
    #[serde(default)]
    pub notification: KeyBindingsList,
    #[serde(default)]
    pub text_input: KeyBindingsList,
    #[serde(default)]
    pub filter_bar: KeyBindingsList,
    #[serde(default)]
    pub modal: KeyBindingsList,
    #[serde(default)]
    pub file_history: KeyBindingsList,
    #[serde(default)]
    pub annotate: KeyBindingsList,
    #[serde(default)]
    pub reflog: KeyBindingsList,
    #[serde(default)]
    pub tree_browser: KeyBindingsList,
    #[serde(default)]
    pub apply_patch: KeyBindingsList,
    #[serde(default)]
    pub conflict: KeyBindingsList,
    #[serde(default)]
    pub branches_popup: KeyBindingsList,
    #[serde(default)]
    pub branch_cleanup: KeyBindingsList,
    #[serde(default)]
    pub worktrees: KeyBindingsList,
    #[serde(default)]
    pub remotes: KeyBindingsList,
    #[serde(default)]
    pub repo_switcher: KeyBindingsList,
    #[serde(default)]
    pub push_dialog: KeyBindingsList,
    #[serde(default)]
    pub dialog: KeyBindingsList,
    #[serde(default)]
    pub rebase_todo: KeyBindingsList,
    #[serde(default)]
    pub menu: KeyBindingsList,
}

impl Default for KeymapConfig {
    fn default() -> Self {
        Self {
            preset: KeymapPreset::default(),
            tree_speed_search: false,
            footer_max_lines: default_footer_max_lines(),
            global: KeyBindingsList::default(),
            log: KeyBindingsList::default(),
            log_changes: KeyBindingsList::default(),
            commit: KeyBindingsList::default(),
            branch: KeyBindingsList::default(),
            diff: KeyBindingsList::default(),
            stash: KeyBindingsList::default(),
            console: KeyBindingsList::default(),
            notification: KeyBindingsList::default(),
            text_input: KeyBindingsList::default(),
            filter_bar: KeyBindingsList::default(),
            modal: KeyBindingsList::default(),
            file_history: KeyBindingsList::default(),
            annotate: KeyBindingsList::default(),
            reflog: KeyBindingsList::default(),
            tree_browser: KeyBindingsList::default(),
            apply_patch: KeyBindingsList::default(),
            conflict: KeyBindingsList::default(),
            branches_popup: KeyBindingsList::default(),
            branch_cleanup: KeyBindingsList::default(),
            worktrees: KeyBindingsList::default(),
            remotes: KeyBindingsList::default(),
            repo_switcher: KeyBindingsList::default(),
            push_dialog: KeyBindingsList::default(),
            dialog: KeyBindingsList::default(),
            rebase_todo: KeyBindingsList::default(),
            menu: KeyBindingsList::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyBindingsList {
    #[serde(default)]
    pub key_bindings: Vec<KeyBindingConfig>,
    #[serde(default)]
    pub prepend_keymap: Vec<KeyBindingConfig>,
    #[serde(default)]
    pub append_keymap: Vec<KeyBindingConfig>,
}

#[derive(Default)]
struct ParsedKeyCache(OnceLock<Option<(crate::keymap::KeySequence, String)>>);

impl fmt::Debug for ParsedKeyCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ParsedKeyCache")
            .field(&self.0.get().is_some())
            .finish()
    }
}

impl Clone for ParsedKeyCache {
    fn clone(&self) -> Self {
        let lock = OnceLock::new();
        if let Some(val) = self.0.get() {
            let _ = lock.set(val.clone());
        }
        Self(lock)
    }
}

impl PartialEq for ParsedKeyCache {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for ParsedKeyCache {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyBindingConfig {
    #[serde(deserialize_with = "deserialize_key_seq")]
    pub on: Vec<String>,
    pub run: KeyAction,
    #[serde(default)]
    pub desc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_hint: Option<bool>,
    #[serde(skip)]
    parsed: ParsedKeyCache,
    /// Only the two inherited Diff arrows yield to Log workspace navigation.
    /// Explicit overlays (even the same scroll action) have normal priority.
    #[serde(skip)]
    pub(crate) stock_diff_arrow: bool,
}

impl KeyBindingConfig {
    fn ensure_parsed(&self) -> Option<&(crate::keymap::KeySequence, String)> {
        self.parsed
            .0
            .get_or_init(|| {
                crate::keymap::KeySequence::parse(&self.on).map(|seq| {
                    let disp = seq.to_display_string();
                    (seq, disp)
                })
            })
            .as_ref()
    }

    pub fn parsed_seq(&self) -> Option<&crate::keymap::KeySequence> {
        self.ensure_parsed().map(|(seq, _)| seq)
    }

    pub fn display_key(&self) -> Option<&str> {
        self.ensure_parsed().map(|(_, disp)| disp.as_str())
    }

    pub fn precompile(&self) {
        let _ = self.ensure_parsed();
    }

    #[cfg(test)]
    pub fn is_precompiled(&self) -> bool {
        self.parsed.0.get().is_some()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeymapConfigOverlay {
    pub preset: Option<KeymapPreset>,
    pub tree_speed_search: Option<bool>,
    pub footer_max_lines: Option<u16>,
    pub global: Option<KeyBindingsList>,
    pub log: Option<KeyBindingsList>,
    pub log_changes: Option<KeyBindingsList>,
    pub commit: Option<KeyBindingsList>,
    pub branch: Option<KeyBindingsList>,
    pub diff: Option<KeyBindingsList>,
    pub stash: Option<KeyBindingsList>,
    pub console: Option<KeyBindingsList>,
    pub notification: Option<KeyBindingsList>,
    pub text_input: Option<KeyBindingsList>,
    pub filter_bar: Option<KeyBindingsList>,
    pub modal: Option<KeyBindingsList>,
    pub file_history: Option<KeyBindingsList>,
    pub annotate: Option<KeyBindingsList>,
    pub reflog: Option<KeyBindingsList>,
    pub tree_browser: Option<KeyBindingsList>,
    pub apply_patch: Option<KeyBindingsList>,
    pub conflict: Option<KeyBindingsList>,
    pub branches_popup: Option<KeyBindingsList>,
    pub branch_cleanup: Option<KeyBindingsList>,
    pub worktrees: Option<KeyBindingsList>,
    pub remotes: Option<KeyBindingsList>,
    pub repo_switcher: Option<KeyBindingsList>,
    pub push_dialog: Option<KeyBindingsList>,
    pub dialog: Option<KeyBindingsList>,
    pub rebase_todo: Option<KeyBindingsList>,
    pub menu: Option<KeyBindingsList>,
}

impl KeymapConfigOverlay {
    pub(super) fn invalid_binding(&self) -> Option<&KeyBindingConfig> {
        KeymapScope::ALL
            .into_iter()
            .filter_map(|scope| self.section(scope))
            .flat_map(|section| {
                section
                    .key_bindings
                    .iter()
                    .chain(&section.prepend_keymap)
                    .chain(&section.append_keymap)
            })
            .find(|b| b.parsed_seq().is_none() || matches!(b.run, KeyAction::Unknown(_)))
    }

    fn section(&self, scope: KeymapScope) -> Option<&KeyBindingsList> {
        match scope {
            KeymapScope::Global => self.global.as_ref(),
            KeymapScope::Log => self.log.as_ref(),
            KeymapScope::LogChanges => self.log_changes.as_ref(),
            KeymapScope::Commit => self.commit.as_ref(),
            KeymapScope::Branch => self.branch.as_ref(),
            KeymapScope::Diff => self.diff.as_ref(),
            KeymapScope::Stash => self.stash.as_ref(),
            KeymapScope::Console => self.console.as_ref(),
            KeymapScope::Notification => self.notification.as_ref(),
            KeymapScope::TextInput => self.text_input.as_ref(),
            KeymapScope::FilterBar => self.filter_bar.as_ref(),
            KeymapScope::Modal => self.modal.as_ref(),
            KeymapScope::FileHistory => self.file_history.as_ref(),
            KeymapScope::Annotate => self.annotate.as_ref(),
            KeymapScope::Reflog => self.reflog.as_ref(),
            KeymapScope::TreeBrowser => self.tree_browser.as_ref(),
            KeymapScope::ApplyPatch => self.apply_patch.as_ref(),
            KeymapScope::Conflict => self.conflict.as_ref(),
            KeymapScope::BranchesPopup => self.branches_popup.as_ref(),
            KeymapScope::BranchCleanup => self.branch_cleanup.as_ref(),
            KeymapScope::Worktrees => self.worktrees.as_ref(),
            KeymapScope::Remotes => self.remotes.as_ref(),
            KeymapScope::RepoSwitcher => self.repo_switcher.as_ref(),
            KeymapScope::PushDialog => self.push_dialog.as_ref(),
            KeymapScope::Dialog => self.dialog.as_ref(),
            KeymapScope::RebaseTodo => self.rebase_todo.as_ref(),
            KeymapScope::Menu => self.menu.as_ref(),
        }
    }
}

fn keys_equal(a: &[String], b: &[String]) -> bool {
    if a == b {
        return true;
    }
    match (
        crate::keymap::KeySequence::parse(a),
        crate::keymap::KeySequence::parse(b),
    ) {
        (Some(sa), Some(sb)) => sa == sb,
        _ => false,
    }
}

fn is_active_run(run: &KeyAction) -> bool {
    run.is_active()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MergeMode {
    Replace,
    Prepend,
    Append,
}

fn find_exact_binding<'a>(
    base: &'a [KeyBindingConfig],
    entry: &KeyBindingConfig,
) -> Option<&'a KeyBindingConfig> {
    base.iter()
        .find(|existing| keys_equal(&existing.on, &entry.on) && existing.run == entry.run)
}

fn push_unique_action(list: &mut Vec<KeyAction>, action: &KeyAction) {
    if !list.contains(action) {
        list.push(action.clone());
    }
}

fn demote_inherited_hints(base: &mut [KeyBindingConfig], demote_runs: &[KeyAction]) {
    if demote_runs.is_empty() {
        return;
    }
    for existing in base {
        if existing.show_hint == Some(true) && demote_runs.contains(&existing.run) {
            existing.show_hint = None;
        }
    }
}

fn apply_overlay_entries(
    base: &mut Vec<KeyBindingConfig>,
    entries: &[KeyBindingConfig],
    mode: MergeMode,
) {
    if entries.is_empty() {
        return;
    }

    let base_has_hint: Vec<KeyAction> = base
        .iter()
        .filter(|b| is_active_run(&b.run) && b.show_hint == Some(true))
        .map(|b| b.run.clone())
        .collect();

    let mut demote_runs: Vec<KeyAction> = Vec::new();
    let mut handled_runs: Vec<KeyAction> = Vec::new();
    for ov in entries {
        if !is_active_run(&ov.run) {
            continue;
        }
        if ov.show_hint.is_some() {
            push_unique_action(&mut demote_runs, &ov.run);
            push_unique_action(&mut handled_runs, &ov.run);
        } else if find_exact_binding(base, ov).is_some_and(|e| e.show_hint.is_some()) {
            push_unique_action(&mut handled_runs, &ov.run);
        }
    }

    let mut resolved = Vec::with_capacity(entries.len());
    for ov in entries {
        if ov.run == KeyAction::Noop {
            // Keep explicit unbinds in the merged scope so lookup stops here instead
            // of falling through to a lower-priority scope binding the same key.
            let mut entry = ov.clone();
            entry.show_hint = None;
            resolved.push(entry);
            continue;
        }
        if !is_active_run(&ov.run) {
            continue;
        }
        let mut entry = ov.clone();
        if entry.show_hint.is_none() {
            if let Some(exact) = find_exact_binding(base, &entry)
                && exact.show_hint.is_some()
            {
                entry.show_hint = exact.show_hint;
            } else if mode != MergeMode::Append
                && !handled_runs.contains(&entry.run)
                && base_has_hint.contains(&entry.run)
                && !demote_runs.contains(&entry.run)
            {
                entry.show_hint = Some(true);
                push_unique_action(&mut demote_runs, &entry.run);
            }
        }
        resolved.push(entry);
    }

    let mut orphaned_hint_runs: Vec<KeyAction> = Vec::new();
    base.retain(|existing| {
        let colliding = entries.iter().find(|ov| keys_equal(&ov.on, &existing.on));
        let remove = colliding.is_some()
            || (mode == MergeMode::Replace
                && entries
                    .iter()
                    .any(|ov| is_active_run(&ov.run) && ov.run == existing.run));
        if remove
            && existing.show_hint == Some(true)
            && is_active_run(&existing.run)
            && !demote_runs.contains(&existing.run)
            && colliding.is_none_or(|ov| ov.show_hint != Some(false))
        {
            push_unique_action(&mut orphaned_hint_runs, &existing.run);
        }
        !remove
    });

    demote_inherited_hints(base, &demote_runs);
    match mode {
        MergeMode::Replace | MergeMode::Append => base.extend(resolved),
        MergeMode::Prepend => {
            resolved.append(base);
            *base = resolved;
        }
    }

    for run in orphaned_hint_runs {
        if !base
            .iter()
            .any(|b| b.run == run && b.show_hint == Some(true))
            && let Some(survivor) = base
                .iter_mut()
                .find(|b| b.run == run && b.show_hint.is_none())
        {
            survivor.show_hint = Some(true);
        }
    }
}

fn merge_section(base: &mut Vec<KeyBindingConfig>, overlay: &KeyBindingsList) {
    apply_overlay_entries(base, &overlay.key_bindings, MergeMode::Replace);
    apply_overlay_entries(base, &overlay.prepend_keymap, MergeMode::Prepend);
    apply_overlay_entries(base, &overlay.append_keymap, MergeMode::Append);
}

fn apply_preset_section(base: &mut Vec<KeyBindingConfig>, overlay: &KeyBindingsList) {
    if !overlay.key_bindings.is_empty() {
        *base = overlay.key_bindings.clone();
    }
    apply_overlay_entries(base, &overlay.prepend_keymap, MergeMode::Prepend);
    apply_overlay_entries(base, &overlay.append_keymap, MergeMode::Append);
}

impl KeymapConfig {
    pub fn section(&self, scope: KeymapScope) -> &KeyBindingsList {
        match scope {
            KeymapScope::Global => &self.global,
            KeymapScope::Log => &self.log,
            KeymapScope::LogChanges => &self.log_changes,
            KeymapScope::Commit => &self.commit,
            KeymapScope::Branch => &self.branch,
            KeymapScope::Diff => &self.diff,
            KeymapScope::Stash => &self.stash,
            KeymapScope::Console => &self.console,
            KeymapScope::Notification => &self.notification,
            KeymapScope::TextInput => &self.text_input,
            KeymapScope::FilterBar => &self.filter_bar,
            KeymapScope::Modal => &self.modal,
            KeymapScope::FileHistory => &self.file_history,
            KeymapScope::Annotate => &self.annotate,
            KeymapScope::Reflog => &self.reflog,
            KeymapScope::TreeBrowser => &self.tree_browser,
            KeymapScope::ApplyPatch => &self.apply_patch,
            KeymapScope::Conflict => &self.conflict,
            KeymapScope::BranchesPopup => &self.branches_popup,
            KeymapScope::BranchCleanup => &self.branch_cleanup,
            KeymapScope::Worktrees => &self.worktrees,
            KeymapScope::Remotes => &self.remotes,
            KeymapScope::RepoSwitcher => &self.repo_switcher,
            KeymapScope::PushDialog => &self.push_dialog,
            KeymapScope::Dialog => &self.dialog,
            KeymapScope::RebaseTodo => &self.rebase_todo,
            KeymapScope::Menu => &self.menu,
        }
    }

    pub fn section_mut(&mut self, scope: KeymapScope) -> &mut KeyBindingsList {
        match scope {
            KeymapScope::Global => &mut self.global,
            KeymapScope::Log => &mut self.log,
            KeymapScope::LogChanges => &mut self.log_changes,
            KeymapScope::Commit => &mut self.commit,
            KeymapScope::Branch => &mut self.branch,
            KeymapScope::Diff => &mut self.diff,
            KeymapScope::Stash => &mut self.stash,
            KeymapScope::Console => &mut self.console,
            KeymapScope::Notification => &mut self.notification,
            KeymapScope::TextInput => &mut self.text_input,
            KeymapScope::FilterBar => &mut self.filter_bar,
            KeymapScope::Modal => &mut self.modal,
            KeymapScope::FileHistory => &mut self.file_history,
            KeymapScope::Annotate => &mut self.annotate,
            KeymapScope::Reflog => &mut self.reflog,
            KeymapScope::TreeBrowser => &mut self.tree_browser,
            KeymapScope::ApplyPatch => &mut self.apply_patch,
            KeymapScope::Conflict => &mut self.conflict,
            KeymapScope::BranchesPopup => &mut self.branches_popup,
            KeymapScope::BranchCleanup => &mut self.branch_cleanup,
            KeymapScope::Worktrees => &mut self.worktrees,
            KeymapScope::Remotes => &mut self.remotes,
            KeymapScope::RepoSwitcher => &mut self.repo_switcher,
            KeymapScope::PushDialog => &mut self.push_dialog,
            KeymapScope::Dialog => &mut self.dialog,
            KeymapScope::RebaseTodo => &mut self.rebase_todo,
            KeymapScope::Menu => &mut self.menu,
        }
    }

    fn normalize_sections(&mut self) {
        for scope in KeymapScope::ALL {
            let list = self.section_mut(scope);
            let extra = KeyBindingsList {
                key_bindings: Vec::new(),
                prepend_keymap: std::mem::take(&mut list.prepend_keymap),
                append_keymap: std::mem::take(&mut list.append_keymap),
            };
            merge_section(&mut list.key_bindings, &extra);
        }
    }

    /// Applies a preset definition (`keymaps/<preset>.toml`), where an explicit
    /// `key_bindings` array replaces that scope's base bindings cleanly before
    /// applying `prepend_keymap` / `append_keymap`.
    pub(crate) fn apply_preset_overlay(&mut self, overlay: &KeymapConfigOverlay) {
        if let Some(tss) = overlay.tree_speed_search {
            self.tree_speed_search = tss;
        }
        if let Some(lines) = overlay.footer_max_lines {
            self.footer_max_lines = lines;
        }
        for scope in KeymapScope::ALL {
            if let Some(sec) = overlay.section(scope) {
                apply_preset_section(&mut self.section_mut(scope).key_bindings, sec);
            }
        }
        self.precompile_all();
    }

    pub fn for_preset(preset: KeymapPreset) -> Self {
        let mut cfg: KeymapConfig =
            toml::from_str(crate::config::BUILTIN_KEYMAP_DEFAULT_TOML).unwrap_or_default();
        cfg.preset = KeymapPreset::Default;
        for b in &mut cfg.diff.key_bindings {
            b.stock_diff_arrow = matches!(
                (&b.run, b.on.as_slice()),
                (KeyAction::DiffScrollLeft, [key]) if key == "<Left>"
            ) || matches!(
                (&b.run, b.on.as_slice()),
                (KeyAction::DiffScrollRight, [key]) if key == "<Right>"
            );
        }
        cfg.normalize_sections();

        if let Some(source) = preset.embedded_toml()
            && let Ok(overlay) = toml::from_str(source)
        {
            cfg.apply_preset_overlay(&overlay);
        }
        cfg.preset = preset;
        cfg.precompile_all();
        cfg
    }

    pub fn precompile_all(&self) {
        for scope in KeymapScope::ALL {
            for b in self.bindings_for(scope) {
                b.precompile();
            }
        }
    }

    pub fn merge_overlay(&mut self, overlay: &KeymapConfigOverlay) {
        if let Some(p) = &overlay.preset
            && p != &self.preset
        {
            let prev_footer_lines = self.footer_max_lines;
            *self = Self::for_preset(p.clone());
            self.footer_max_lines = prev_footer_lines;
        }
        self.merge_overlay_ignoring_preset(overlay);
    }

    pub(crate) fn merge_overlay_ignoring_preset(&mut self, overlay: &KeymapConfigOverlay) {
        if let Some(tss) = overlay.tree_speed_search {
            self.tree_speed_search = tss;
        }
        if let Some(lines) = overlay.footer_max_lines {
            self.footer_max_lines = lines;
        }
        for scope in KeymapScope::ALL {
            if let Some(sec) = overlay.section(scope) {
                merge_section(&mut self.section_mut(scope).key_bindings, sec);
            }
        }
        self.precompile_all();
    }

    pub fn bindings_for(&self, scope: KeymapScope) -> &[KeyBindingConfig] {
        &self.section(scope).key_bindings
    }

    pub fn primary_key_for(&self, scopes: &[KeymapScope], run: &KeyAction) -> Option<String> {
        for &scope in scopes {
            for b in self.bindings_for(scope) {
                if &b.run == run
                    && let Some(disp) = b.display_key()
                {
                    return Some(disp.to_string());
                }
            }
        }
        None
    }

    pub fn all_keys_for(&self, scopes: &[KeymapScope], run: &KeyAction) -> Vec<String> {
        let mut out = Vec::new();
        for &scope in scopes {
            for b in self.bindings_for(scope) {
                if &b.run == run
                    && let Some(disp) = b.display_key()
                    && !out.iter().any(|existing| existing == disp)
                {
                    out.push(disp.to_string());
                }
            }
        }
        out
    }

    pub fn editor_keys_for(&self, scopes: &[KeymapScope], run: &KeyAction) -> Vec<String> {
        let mut out = Vec::new();
        for &scope in scopes {
            for b in self.bindings_for(scope) {
                if &b.run == run
                    && let Some(seq) = b.parsed_seq()
                    && seq.starts_with_editor_chord()
                    && let Some(disp) = b.display_key()
                    && !out.iter().any(|existing| existing == disp)
                {
                    out.push(disp.to_string());
                }
            }
        }
        out
    }

    pub fn primary_editor_key_for(
        &self,
        scopes: &[KeymapScope],
        run: &KeyAction,
    ) -> Option<String> {
        self.editor_keys_for(scopes, run).into_iter().next()
    }

    /// Returns the primary non-shadowed single-stroke editor-chord sequence for `run` across `scopes`.
    pub fn primary_single_editor_seq_for(
        &self,
        scopes: &[KeymapScope],
        run: &KeyAction,
    ) -> Option<crate::keymap::KeySequence> {
        let mut shadowed = Vec::new();
        for &scope in scopes {
            for b in self.bindings_for(scope) {
                if !b.run.is_active() {
                    continue;
                }
                let Some(seq) = b.parsed_seq() else {
                    continue;
                };
                if !seq.starts_with_editor_chord() {
                    continue;
                }
                let first = &seq.strokes[0];
                if &b.run == run && seq.strokes.len() == 1 {
                    if !shadowed.contains(first) {
                        return Some(seq.clone());
                    }
                } else if !shadowed.contains(first) {
                    shadowed.push(first.clone());
                }
            }
        }
        None
    }

    fn scan_scopes_for_key<'a, R>(
        &'a self,
        scopes: &[KeymapScope],
        key: &crossterm::event::KeyEvent,
        handle: &mut impl FnMut(&'a KeyAction) -> Option<R>,
    ) -> Option<Option<R>> {
        for &scope in scopes {
            for b in self.bindings_for(scope) {
                let Some(seq) = b.parsed_seq() else {
                    continue;
                };
                if seq.strokes.len() == 1 && seq.strokes[0].matches(key) {
                    if !b.run.is_active() {
                        return Some(None);
                    }
                    if let Some(out) = handle(&b.run) {
                        return Some(Some(out));
                    }
                }
            }
        }
        None
    }

    /// Resolves a single-stroke `KeyEvent` across `scopes` in priority order and
    /// returns the first `Some` that `handle` produces for a matching binding.
    ///
    /// `handle` is both the filter and the dispatcher: returning `None` skips that
    /// binding and lookup continues, so it must not mutate state on that path.
    /// A binding to `KeyAction::Noop` (unbinding) stops lookup immediately and
    /// returns `None` rather than falling through to a lower-priority scope.
    /// When a modified `Esc` (e.g. `Ctrl+Esc` / `Alt+Esc`) is not handled,
    /// retries with bare `Esc` so `Esc` cancellation remains reliable across terminals.
    pub fn dispatch_key<'a, R>(
        &'a self,
        scopes: &[KeymapScope],
        key: &crossterm::event::KeyEvent,
        handle: impl FnMut(&'a KeyAction) -> Option<R>,
    ) -> Option<R> {
        self.dispatch_key_or_else(scopes, key, handle, || None)
    }

    /// Like [`Self::dispatch_key`], but runs the fallback only when lookup
    /// misses. An explicit unbinding also blocks the fallback.
    pub(crate) fn dispatch_key_or_else<'a, R>(
        &'a self,
        scopes: &[KeymapScope],
        key: &crossterm::event::KeyEvent,
        mut handle: impl FnMut(&'a KeyAction) -> Option<R>,
        fallback: impl FnOnce() -> Option<R>,
    ) -> Option<R> {
        if let Some(res) = self.scan_scopes_for_key(scopes, key, &mut handle) {
            return res;
        }
        if key.code == crossterm::event::KeyCode::Esc && !key.modifiers.is_empty() {
            let bare_esc = crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Esc,
                crossterm::event::KeyModifiers::NONE,
            );
            if let Some(res) = self.scan_scopes_for_key(scopes, &bare_esc, &mut handle) {
                return res;
            }
        }
        fallback()
    }

    /// Matches a single-stroke `KeyEvent` across `scopes` in priority order,
    /// accepting the first binding whose action passes `allow`
    /// (see [`Self::dispatch_key`] for `noop` and bare-`Esc` semantics).
    pub fn match_key_in_scopes<'a, F>(
        &'a self,
        scopes: &[KeymapScope],
        key: &crossterm::event::KeyEvent,
        mut allow: F,
    ) -> Option<&'a KeyAction>
    where
        F: FnMut(&KeyAction) -> bool,
    {
        self.dispatch_key(scopes, key, |a| allow(a).then_some(a))
    }

    /// Returns `true` when `key` matches `target` across `scopes` without being
    /// shadowed by an earlier active binding (or `noop`) in those scopes.
    pub fn matches_action_in_scopes(
        &self,
        scopes: &[KeymapScope],
        key: &crossterm::event::KeyEvent,
        target: &KeyAction,
    ) -> bool {
        self.match_key_in_scopes(scopes, key, |_| true) == Some(target)
    }

    /// Returns the primary display key string for `action`, or `"—"` if unbound.
    pub fn hint_key(&self, scopes: &[KeymapScope], action: &KeyAction) -> String {
        self.primary_key_for(scopes, action)
            .unwrap_or_else(|| "—".to_string())
    }

    /// Joins distinct primary display keys for `actions` with `sep`, falling back to `"—"`.
    pub fn hint_keys_joined(
        &self,
        scopes: &[KeymapScope],
        actions: &[KeyAction],
        sep: &str,
    ) -> String {
        let mut keys: Vec<String> = Vec::new();
        for action in actions {
            if let Some(k) = self.primary_key_for(scopes, action)
                && !keys.contains(&k)
            {
                keys.push(k);
            }
        }
        if keys.is_empty() {
            "—".to_string()
        } else {
            keys.join(sep)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precompile_all_populates_parsed_key_cache() {
        let cfg = KeymapConfig::default();
        cfg.precompile_all();
        for scope in KeymapScope::ALL {
            for b in cfg.bindings_for(scope) {
                assert!(
                    b.is_precompiled(),
                    "binding for {:?} with on={:?} must be precompiled",
                    b.run,
                    b.on
                );
                assert!(b.parsed_seq().is_some());
                assert!(b.display_key().is_some());
            }
        }
    }
}
