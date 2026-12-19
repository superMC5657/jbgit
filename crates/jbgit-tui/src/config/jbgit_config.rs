use std::cell::RefCell;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::keymap_config::KeymapPreset;

thread_local! {
    static OVERLAY_DIAGNOSTICS: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

/// Captures overlay validation diagnostics emitted while `f` parses a TOML overlay.
pub(crate) fn with_overlay_diagnostics<R>(f: impl FnOnce() -> R) -> (R, Vec<String>) {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            OVERLAY_DIAGNOSTICS.with(|slot| *slot.borrow_mut() = None);
        }
    }
    OVERLAY_DIAGNOSTICS.with(|slot| *slot.borrow_mut() = Some(Vec::new()));
    let _guard = Guard;
    let res = f();
    let diags = OVERLAY_DIAGNOSTICS
        .with(|slot| slot.borrow_mut().take())
        .unwrap_or_default();
    (res, diags)
}

fn push_overlay_diagnostic(msg: String) {
    OVERLAY_DIAGNOSTICS.with(|slot| {
        if let Some(buf) = slot.borrow_mut().as_mut() {
            buf.push(msg);
        }
    });
}

trait ConfigStringPref: Sized {
    const PREF_NAME: &'static str;
    const VALID_VALUES: &'static [&'static str];
    fn parse_pref(s: &str) -> Option<Self>;
}

fn deserialize_opt_string_pref<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: ConfigStringPref,
{
    let raw = Option::<toml::Value>::deserialize(deserializer)?;
    let Some(val) = raw else {
        return Ok(None);
    };
    let parsed = val.as_str().and_then(T::parse_pref);
    if parsed.is_none() {
        push_overlay_diagnostic(format!(
            "invalid value {val} for {} (expected one of: {}), ignoring override",
            T::PREF_NAME,
            T::VALID_VALUES.join(", ")
        ));
    }
    Ok(parsed)
}

macro_rules! define_string_pref_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            key = $pref_name:literal;
            $(
                $(#[$vmeta:meta])*
                $variant:ident => $str:literal $(| $alias:literal)*
            ),+ $(,)?
        }
        default = $default:ident;
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name {
            $(
                $(#[$vmeta])*
                $variant,
            )+
        }

        impl Default for $name {
            fn default() -> Self {
                Self::$default
            }
        }

        impl $name {
            pub const VALID_VALUES: &'static [&'static str] = &[$($str),+];

            pub fn parse(s: &str) -> Option<Self> {
                match s.trim().to_ascii_lowercase().as_str() {
                    $($str $(| $alias)* => Some(Self::$variant),)+
                    _ => None,
                }
            }

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $str,)+
                }
            }
        }

        impl ConfigStringPref for $name {
            const PREF_NAME: &'static str = $pref_name;
            const VALID_VALUES: &'static [&'static str] = Self::VALID_VALUES;

            fn parse_pref(s: &str) -> Option<Self> {
                Self::parse(s)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let s = String::deserialize(deserializer)?;
                Self::parse(&s).ok_or_else(|| {
                    serde::de::Error::unknown_variant(&s, Self::VALID_VALUES)
                })
            }
        }
    };
}

define_string_pref_enum! {
    /// `[log].diff_dock` — default dock position of the Log Diff preview pane.
    pub enum DiffDockPref {
        key = "[log].diff_dock";
        Details => "details",
        Right => "right",
        Bottom => "bottom",
    }
    default = Details;
}

impl DiffDockPref {
    pub const fn to_dock(self) -> crate::log_view::DiffPreviewDock {
        match self {
            Self::Details => crate::log_view::DiffPreviewDock::Details,
            Self::Right => crate::log_view::DiffPreviewDock::Right,
            Self::Bottom => crate::log_view::DiffPreviewDock::Bottom,
        }
    }
}

define_string_pref_enum! {
    /// `[log].branches_pane` — initial visibility mode of the Log left Branches tree.
    pub enum BranchesPanePref {
        key = "[log].branches_pane";
        Auto => "auto",
        Expanded => "expanded",
        Collapsed => "collapsed",
    }
    default = Auto;
}

define_string_pref_enum! {
    /// `[log].sort_type` — graph topological sorting strategy.
    pub enum LogSortTypePref {
        key = "[log].sort_type";
        IntelliSort => "intellisort",
        Topo => "topo",
    }
    default = IntelliSort;
}

impl LogSortTypePref {
    pub const fn to_core(self) -> jbgit_core::graph::SortType {
        match self {
            Self::IntelliSort => jbgit_core::graph::SortType::IntelliSort,
            Self::Topo => jbgit_core::graph::SortType::Topo,
        }
    }
}

define_string_pref_enum! {
    /// `[commit].gpg_sign` — default commit GPG signing override.
    pub enum CommitGpgSignPref {
        key = "[commit].gpg_sign";
        Auto => "auto",
        Sign => "sign",
        NoSign => "no-sign",
    }
    default = Auto;
}

impl CommitGpgSignPref {
    pub const fn to_opt(self) -> Option<bool> {
        match self {
            Self::Auto => None,
            Self::Sign => Some(true),
            Self::NoSign => Some(false),
        }
    }
}

define_string_pref_enum! {
    /// `[annotate].color_mode` — gutter coloring mode for Git Blame.
    pub enum AnnotateColorModePref {
        key = "[annotate].color_mode";
        Age => "age",
        Author => "author",
        None => "none",
    }
    default = Age;
}

impl AnnotateColorModePref {
    pub const fn to_mode(self) -> crate::log_view::AnnotateColorMode {
        match self {
            Self::Age => crate::log_view::AnnotateColorMode::Age,
            Self::Author => crate::log_view::AnnotateColorMode::Author,
            Self::None => crate::log_view::AnnotateColorMode::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LanguagePref {
    #[default]
    ZhCn,
    EnUs,
    Auto,
    Custom(String),
}

impl LanguagePref {
    pub fn parse(s: &str) -> Self {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("auto") {
            Self::Auto
        } else if trimmed.eq_ignore_ascii_case("zh-cn") || trimmed.eq_ignore_ascii_case("zh_cn") {
            Self::ZhCn
        } else if trimmed.eq_ignore_ascii_case("en-us") || trimmed.eq_ignore_ascii_case("en_us") {
            Self::EnUs
        } else {
            Self::Custom(trimmed.to_string())
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
            Self::Auto => "auto",
            Self::Custom(s) => s.as_str(),
        }
    }
}

impl Serialize for LanguagePref {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for LanguagePref {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::parse(&s))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DefaultTab {
    #[default]
    Log,
    Commit,
    Branches,
    Stash,
    Console,
}

impl DefaultTab {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "log" => Some(Self::Log),
            "commit" | "stage" => Some(Self::Commit),
            "branches" => Some(Self::Branches),
            "stash" => Some(Self::Stash),
            "console" => Some(Self::Console),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Log => "log",
            Self::Commit => "commit",
            Self::Branches => "branches",
            Self::Stash => "stash",
            Self::Console => "console",
        }
    }
}

impl Serialize for DefaultTab {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for DefaultTab {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::parse(&s).unwrap_or_default())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ThemeFlavor {
    #[default]
    Darcula,
    CatppuccinMocha,
    GruvboxDark,
    Custom(String),
}

impl ThemeFlavor {
    pub fn parse(s: &str) -> Self {
        let trimmed = s.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "" | "darcula" => Self::Darcula,
            "catppuccin" | "catppuccin-mocha" | "catppuccin_mocha" => Self::CatppuccinMocha,
            "gruvbox" | "gruvbox-dark" | "gruvbox_dark" => Self::GruvboxDark,
            _ => Self::Custom(trimmed.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Darcula => "darcula",
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::GruvboxDark => "gruvbox-dark",
            Self::Custom(s) => s.as_str(),
        }
    }
}

impl Serialize for ThemeFlavor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ThemeFlavor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::parse(&s))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GraphBackendPref {
    #[default]
    Auto,
    Vector,
    Cell,
}

impl GraphBackendPref {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "vector" => Some(Self::Vector),
            "cell" | "grid" | "character_grid" => Some(Self::Cell),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Vector => "vector",
            Self::Cell => "cell",
        }
    }
}

impl Serialize for GraphBackendPref {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for GraphBackendPref {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::parse(&s).unwrap_or_default())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GlyphModePref {
    #[default]
    NerdFont,
    Unicode,
}

impl GlyphModePref {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "nerd_font" | "nerdfont" | "nerd-font" => Some(Self::NerdFont),
            "unicode" => Some(Self::Unicode),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NerdFont => "nerd_font",
            Self::Unicode => "unicode",
        }
    }
}

impl Serialize for GlyphModePref {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for GlyphModePref {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::parse(&s).unwrap_or_default())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusScanModePref {
    #[default]
    Auto,
    Always,
    Never,
}

impl StatusScanModePref {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "always" | "true" | "on" => Some(Self::Always),
            "never" | "false" | "off" => Some(Self::Never),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Never => "never",
        }
    }

    pub const fn to_engine(self) -> jbgit_engine::StatusScanMode {
        match self {
            Self::Auto => jbgit_engine::StatusScanMode::Auto,
            Self::Always => jbgit_engine::StatusScanMode::Always,
            Self::Never => jbgit_engine::StatusScanMode::Never,
        }
    }
}

impl Serialize for StatusScanModePref {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for StatusScanModePref {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::parse(&s).unwrap_or_default())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PerformanceSection {
    #[serde(default = "default_large_index_entries")]
    pub large_index_entries: usize,
    #[serde(default)]
    pub worktree_renames: StatusScanModePref,
    #[serde(default = "default_recurse_untracked")]
    pub recurse_untracked_dirs: StatusScanModePref,
    #[serde(default = "default_true")]
    pub load_commit_bodies: bool,
}

fn default_large_index_entries() -> usize {
    jbgit_engine::pool::LARGE_INDEX_ENTRIES
}

fn default_recurse_untracked() -> StatusScanModePref {
    StatusScanModePref::Always
}

impl Default for PerformanceSection {
    fn default() -> Self {
        Self {
            large_index_entries: default_large_index_entries(),
            worktree_renames: StatusScanModePref::Auto,
            recurse_untracked_dirs: StatusScanModePref::Always,
            load_commit_bodies: true,
        }
    }
}

impl PerformanceSection {
    pub fn to_engine_config(&self) -> jbgit_engine::StatusScanConfig {
        jbgit_engine::StatusScanConfig {
            large_index_entries: self.large_index_entries,
            worktree_renames: self.worktree_renames.to_engine(),
            recurse_untracked_dirs: self.recurse_untracked_dirs.to_engine(),
            load_commit_bodies: self.load_commit_bodies,
            commit_page_size: jbgit_engine::DEFAULT_COMMIT_PAGE_SIZE,
        }
    }
}

/// `[annotate].detect_moves` preference; accepts legacy booleans (`false` -> `None`,
/// `true` -> `AcrossFiles`) as well as `"none"`, `"within-file"`, and `"across-files"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MoveDetectionPref {
    #[default]
    None,
    WithinFile,
    AcrossFiles,
}

impl MoveDetectionPref {
    pub const fn to_core(self) -> jbgit_core::MoveDetection {
        match self {
            Self::None => jbgit_core::MoveDetection::None,
            Self::WithinFile => jbgit_core::MoveDetection::WithinFile,
            Self::AcrossFiles => jbgit_core::MoveDetection::AcrossFiles,
        }
    }
}

impl Serialize for MoveDetectionPref {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let s = match self {
            Self::None => "none",
            Self::WithinFile => "within-file",
            Self::AcrossFiles => "across-files",
        };
        serializer.serialize_str(s)
    }
}

impl<'de> Deserialize<'de> for MoveDetectionPref {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = MoveDetectionPref;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a boolean or \"none\" | \"within-file\" | \"across-files\"")
            }

            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(if v {
                    MoveDetectionPref::AcrossFiles
                } else {
                    MoveDetectionPref::None
                })
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                match v.trim().to_ascii_lowercase().as_str() {
                    "none" | "off" | "false" => Ok(MoveDetectionPref::None),
                    "within-file" | "within_file" | "m" | "-m" => Ok(MoveDetectionPref::WithinFile),
                    "across-files" | "across_files" | "c" | "-m -c" | "true" => {
                        Ok(MoveDetectionPref::AcrossFiles)
                    }
                    other => Err(E::unknown_variant(
                        other,
                        &["none", "within-file", "across-files"],
                    )),
                }
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AnnotateSection {
    #[serde(default)]
    pub ignore_whitespace: bool,
    #[serde(default)]
    pub detect_moves: MoveDetectionPref,
    #[serde(default)]
    pub prefer_commit_date: bool,
    #[serde(default = "default_annotate_gutter_width")]
    pub gutter_width: usize,
    #[serde(default)]
    pub color_mode: AnnotateColorModePref,
    #[serde(default = "default_true")]
    pub show_hash: bool,
    #[serde(default = "default_true")]
    pub show_author: bool,
    #[serde(default = "default_true")]
    pub show_date: bool,
}

fn default_annotate_gutter_width() -> usize {
    28
}

impl Default for AnnotateSection {
    fn default() -> Self {
        Self {
            ignore_whitespace: false,
            detect_moves: MoveDetectionPref::None,
            prefer_commit_date: false,
            gutter_width: default_annotate_gutter_width(),
            color_mode: AnnotateColorModePref::Age,
            show_hash: true,
            show_author: true,
            show_date: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PushSection {
    #[serde(default = "default_protected_branches")]
    pub protected_branches: Vec<String>,
}

fn default_protected_branches() -> Vec<String> {
    vec!["main".to_string(), "master".to_string()]
}

impl Default for PushSection {
    fn default() -> Self {
        Self {
            protected_branches: default_protected_branches(),
        }
    }
}

fn deserialize_opt_non_empty<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(raw.filter(|s| !s.trim().is_empty()))
}

/// `[worktree]` — defaults of New Worktree (Spec 12 Issue 10 / Spec 13 Issue 14).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeSection {
    /// Directory new working trees are created in (`<dir>/<repo>-<branch>`);
    /// unset / empty = the main working tree's parent directory. `~/` expands.
    #[serde(default, deserialize_with = "deserialize_opt_non_empty")]
    pub default_parent: Option<String>,
    /// Optional shell/setup command offered to run after a new working tree is
    /// created (prompted for confirmation, never executed silently).
    #[serde(default, deserialize_with = "deserialize_opt_non_empty")]
    pub setup_command: Option<String>,
}

/// `[git]` — external `git` CLI executable override (Spec 13 Issue 13).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitSection {
    /// Explicit path to the `git` executable; empty / unset = auto-detect
    /// via `PATH` and standard OS install directories.
    #[serde(default, deserialize_with = "deserialize_opt_non_empty")]
    pub executable: Option<String>,
}

impl GitSection {
    /// Returns the trimmed non-empty override path, if configured.
    pub fn configured_executable(&self) -> Option<&str> {
        self.executable
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

/// `[commit]` — commit pre-flight safety & workbench default preferences.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommitSection {
    /// Warn before committing staged text files with CRLF line endings when
    /// `core.autocrlf` is neither `true` nor `input`.
    #[serde(default = "default_true")]
    pub warn_crlf: bool,
    #[serde(default = "default_true")]
    pub group_by_dir: bool,
    #[serde(default)]
    pub show_ignored: bool,
    #[serde(default)]
    pub signoff: bool,
    #[serde(default = "default_true")]
    pub run_hooks: bool,
    #[serde(default)]
    pub gpg_sign: CommitGpgSignPref,
}

impl Default for CommitSection {
    fn default() -> Self {
        Self {
            warn_crlf: true,
            group_by_dir: true,
            show_ignored: false,
            signoff: false,
            run_hooks: true,
            gpg_sign: CommitGpgSignPref::Auto,
        }
    }
}

/// `[update] mode` — how Update Project integrates upstream changes.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateModePref {
    /// Follow `branch.<name>.rebase` / `pull.rebase`.
    #[default]
    GitConfig,
    Merge,
    Rebase,
}

impl UpdateModePref {
    pub fn to_update_mode(self) -> Option<jbgit_core::UpdateMode> {
        match self {
            Self::GitConfig => None,
            Self::Merge => Some(jbgit_core::UpdateMode::Merge),
            Self::Rebase => Some(jbgit_core::UpdateMode::Rebase),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateSection {
    #[serde(default)]
    pub mode: UpdateModePref,
    /// Stash local changes before updating and restore them afterwards.
    #[serde(default = "default_true")]
    pub save_changes: bool,
    /// Fast-forward other local branches that track an upstream.
    #[serde(default = "default_true")]
    pub update_other_branches: bool,
}

impl Default for UpdateSection {
    fn default() -> Self {
        Self {
            mode: UpdateModePref::GitConfig,
            save_changes: true,
            update_other_branches: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeymapSection {
    #[serde(default)]
    pub preset: KeymapPreset,
    #[serde(default = "default_footer_max_lines")]
    pub footer_max_lines: u16,
    #[serde(default)]
    pub tree_speed_search: Option<bool>,
}

fn default_footer_max_lines() -> u16 {
    1
}

impl Default for KeymapSection {
    fn default() -> Self {
        Self {
            preset: KeymapPreset::default(),
            footer_max_lines: default_footer_max_lines(),
            tree_speed_search: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct JbgitConfig {
    #[serde(default)]
    pub general: GeneralSection,
    #[serde(default)]
    pub git: GitSection,
    #[serde(default)]
    pub commit: CommitSection,
    #[serde(default)]
    pub keymap: KeymapSection,
    #[serde(default)]
    pub graph: GraphSection,
    #[serde(default)]
    pub log: LogSection,
    #[serde(default)]
    pub diff: DiffSection,
    #[serde(default)]
    pub annotate: AnnotateSection,
    #[serde(default)]
    pub push: PushSection,
    #[serde(default)]
    pub update: UpdateSection,
    #[serde(default)]
    pub worktree: WorktreeSection,
    #[serde(default)]
    pub layout: LayoutSection,
    #[serde(default)]
    pub performance: PerformanceSection,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LogSection {
    #[serde(default)]
    pub diff_dock: DiffDockPref,
    #[serde(default)]
    pub diff_preview: bool,
    #[serde(default)]
    pub branches_pane: BranchesPanePref,
    #[serde(default = "default_true")]
    pub group_changes_by_dir: bool,
    /// When a Path filter is active, show only changes affecting the filtered
    /// paths in the Log Changes tree (`ShowOnlyAffectedChangesAction`).
    #[serde(default = "default_true")]
    pub show_only_affected_changes: bool,
    #[serde(default = "default_true")]
    pub highlight_my_commits: bool,
    #[serde(default = "default_true")]
    pub highlight_cherry_picked: bool,
    #[serde(default = "default_true")]
    pub show_author_column: bool,
    #[serde(default = "default_true")]
    pub show_date_column: bool,
    #[serde(default)]
    pub align_labels_right: bool,
    #[serde(default)]
    pub linear_bek: bool,
    #[serde(default = "default_true")]
    pub show_tag_names: bool,
    #[serde(default)]
    pub show_long_edges: bool,
    #[serde(default)]
    pub sort_type: LogSortTypePref,
    #[serde(default)]
    pub first_parent_only: bool,
    #[serde(default = "default_true")]
    pub highlight_current_branch: bool,
    #[serde(default = "default_true")]
    pub highlight_merges: bool,
    #[serde(default)]
    pub show_hash_column: bool,
    #[serde(default)]
    pub show_signature_column: bool,
    #[serde(default = "default_true")]
    pub relative_dates: bool,
    #[serde(default)]
    pub use_author_date: bool,
}

impl Default for LogSection {
    fn default() -> Self {
        Self {
            diff_dock: DiffDockPref::Details,
            diff_preview: false,
            branches_pane: BranchesPanePref::Auto,
            group_changes_by_dir: true,
            show_only_affected_changes: true,
            highlight_my_commits: true,
            highlight_cherry_picked: true,
            show_author_column: true,
            show_date_column: true,
            align_labels_right: false,
            linear_bek: false,
            show_tag_names: true,
            show_long_edges: false,
            sort_type: LogSortTypePref::IntelliSort,
            first_parent_only: false,
            highlight_current_branch: true,
            highlight_merges: true,
            show_hash_column: false,
            show_signature_column: false,
            relative_dates: true,
            use_author_date: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GeneralSection {
    #[serde(default)]
    pub language: LanguagePref,
    #[serde(default)]
    pub default_tab: DefaultTab,
    #[serde(default)]
    pub flavor: ThemeFlavor,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GraphSection {
    #[serde(default)]
    pub backend: GraphBackendPref,
    #[serde(default)]
    pub glyph_mode: GlyphModePref,
    #[serde(default)]
    pub compact_refs: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhitespaceModePref {
    #[default]
    Default,
    IgnoreChange,
    IgnoreAll,
}

impl WhitespaceModePref {
    pub fn parse(s: &str) -> Option<Self> {
        jbgit_core::WhitespaceMode::parse(s).map(Self::from_core)
    }

    pub const fn from_core(mode: jbgit_core::WhitespaceMode) -> Self {
        match mode {
            jbgit_core::WhitespaceMode::Default => Self::Default,
            jbgit_core::WhitespaceMode::IgnoreChange => Self::IgnoreChange,
            jbgit_core::WhitespaceMode::IgnoreAll => Self::IgnoreAll,
        }
    }

    pub const fn to_core(self) -> jbgit_core::WhitespaceMode {
        match self {
            Self::Default => jbgit_core::WhitespaceMode::Default,
            Self::IgnoreChange => jbgit_core::WhitespaceMode::IgnoreChange,
            Self::IgnoreAll => jbgit_core::WhitespaceMode::IgnoreAll,
        }
    }

    pub const fn as_str(self) -> &'static str {
        self.to_core().as_str()
    }
}

impl Serialize for WhitespaceModePref {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for WhitespaceModePref {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::parse(&s).unwrap_or_default())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiffSection {
    #[serde(default = "default_true")]
    pub syntax_highlight: bool,
    #[serde(default = "default_tab_size")]
    pub tab_size: usize,
    #[serde(default = "default_context_lines")]
    pub context_lines: usize,
    #[serde(default)]
    pub whitespace: WhitespaceModePref,
    #[serde(default)]
    pub soft_wrap: bool,
    #[serde(default)]
    pub side_by_side: bool,
}

fn default_true() -> bool {
    true
}

fn default_tab_size() -> usize {
    4
}

fn default_context_lines() -> usize {
    3
}

impl Default for DiffSection {
    fn default() -> Self {
        Self {
            syntax_highlight: true,
            tab_size: 4,
            context_lines: 3,
            whitespace: WhitespaceModePref::Default,
            soft_wrap: false,
            side_by_side: false,
        }
    }
}

pub const RATIO_MIN: f32 = 0.05;
pub const RATIO_MAX: f32 = 0.90;

fn clamp_ratio(num: u32, denom: u64) -> f32 {
    ((num as f64) / (denom as f64)).clamp(RATIO_MIN as f64, RATIO_MAX as f64) as f32
}

/// Validated two-pane weight pair (sum must be > 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairRatio([u32; 2]);

impl PairRatio {
    pub const fn new(a: u32, b: u32) -> Option<Self> {
        if (a as u64) + (b as u64) > 0 {
            Some(Self([a, b]))
        } else {
            None
        }
    }

    pub fn from_slice(weights: &[u32]) -> Option<Self> {
        match weights {
            &[a, b] => Self::new(a, b),
            _ => None,
        }
    }

    pub const fn weights(self) -> [u32; 2] {
        self.0
    }

    pub fn first_ratio(self) -> f32 {
        clamp_ratio(self.0[0], (self.0[0] as u64) + (self.0[1] as u64))
    }
}

impl Serialize for PairRatio {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PairRatio {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Vec::<u32>::deserialize(deserializer)?;
        Self::from_slice(&raw)
            .ok_or_else(|| serde::de::Error::custom("expected 2 non-negative weights with sum > 0"))
    }
}

/// Validated three-pane weight triple (middle + right sum must be > 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TripleRatio([u32; 3]);

impl TripleRatio {
    pub const fn new(a: u32, b: u32, c: u32) -> Option<Self> {
        if (b as u64) + (c as u64) > 0 {
            Some(Self([a, b, c]))
        } else {
            None
        }
    }

    pub fn from_slice(weights: &[u32]) -> Option<Self> {
        match weights {
            &[a, b, c] => Self::new(a, b, c),
            _ => None,
        }
    }

    pub const fn weights(self) -> [u32; 3] {
        self.0
    }

    pub fn split_ratios(self) -> (f32, f32) {
        let [a, b, c] = self.0;
        let bc = (b as u64) + (c as u64);
        let total = (a as u64) + bc;
        (clamp_ratio(a, total), clamp_ratio(b, bc))
    }
}

impl Serialize for TripleRatio {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TripleRatio {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Vec::<u32>::deserialize(deserializer)?;
        Self::from_slice(&raw).ok_or_else(|| {
            serde::de::Error::custom("expected 3 non-negative weights with trailing pair sum > 0")
        })
    }
}

fn deserialize_opt_pair_ratio<'de, D>(deserializer: D) -> Result<Option<PairRatio>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Vec<u32>>::deserialize(deserializer)?;
    Ok(raw.as_deref().and_then(PairRatio::from_slice))
}

fn deserialize_opt_triple_ratio<'de, D>(deserializer: D) -> Result<Option<TripleRatio>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Vec<u32>>::deserialize(deserializer)?;
    Ok(raw.as_deref().and_then(TripleRatio::from_slice))
}

define_string_pref_enum! {
    /// Visual width of the thumb within the one-column scrollbar.
    pub enum ScrollbarWidth {
        key = "[layout].scrollbar_width";
        Thin => "thin",
        Normal => "normal",
        Wide => "wide",
    }
    default = Normal;
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LayoutSection {
    #[serde(default)]
    pub scrollbar_width: ScrollbarWidth,
    #[serde(default = "default_log_ratio")]
    pub log_ratio: TripleRatio,
    #[serde(default = "default_pair::<3, 2>")]
    pub log_details_ratio: PairRatio,
    #[serde(default = "default_pair::<2, 1>")]
    pub log_diff_right_ratio: PairRatio,
    #[serde(default = "default_pair::<3, 2>")]
    pub log_diff_bottom_ratio: PairRatio,
    #[serde(default = "default_pair::<1, 2>")]
    pub commit_ratio: PairRatio,
    #[serde(default = "default_pair::<3, 2>")]
    pub commit_left_ratio: PairRatio,
    #[serde(default = "default_pair::<2, 3>")]
    pub stash_ratio: PairRatio,
    #[serde(default = "default_pair::<1, 2>")]
    pub stash_preview_ratio: PairRatio,
    #[serde(default = "default_pair::<2, 3>")]
    pub console_ratio: PairRatio,
    #[serde(default = "default_pair::<2, 3>")]
    pub file_history_ratio: PairRatio,
    #[serde(default = "default_pair::<2, 3>")]
    pub file_history_vertical_ratio: PairRatio,
    #[serde(default = "default_pair::<12, 13>")]
    pub reflog_ratio: PairRatio,
    #[serde(default = "default_pair::<9, 11>")]
    pub reflog_vertical_ratio: PairRatio,
    #[serde(default = "default_pair::<7, 13>")]
    pub reflog_right_ratio: PairRatio,
}

fn default_log_ratio() -> TripleRatio {
    TripleRatio([1, 3, 2])
}

fn default_pair<const A: u32, const B: u32>() -> PairRatio {
    PairRatio([A, B])
}

impl Default for LayoutSection {
    fn default() -> Self {
        Self {
            scrollbar_width: ScrollbarWidth::default(),
            log_ratio: default_log_ratio(),
            log_details_ratio: default_pair::<3, 2>(),
            log_diff_right_ratio: default_pair::<2, 1>(),
            log_diff_bottom_ratio: default_pair::<3, 2>(),
            commit_ratio: default_pair::<1, 2>(),
            commit_left_ratio: default_pair::<3, 2>(),
            stash_ratio: default_pair::<2, 3>(),
            stash_preview_ratio: default_pair::<1, 2>(),
            console_ratio: default_pair::<2, 3>(),
            file_history_ratio: default_pair::<2, 3>(),
            file_history_vertical_ratio: default_pair::<2, 3>(),
            reflog_ratio: default_pair::<12, 13>(),
            reflog_vertical_ratio: default_pair::<9, 11>(),
            reflog_right_ratio: default_pair::<7, 13>(),
        }
    }
}

impl LayoutSection {
    pub fn splitter_defaults(&self) -> [(jbgit_core::SplitterId, f32); 15] {
        let (log_left, log_right) = self.log_ratio.split_ratios();
        [
            (jbgit_core::SplitterId::LogLeftHorizontal, log_left),
            (jbgit_core::SplitterId::LogRightHorizontal, log_right),
            (
                jbgit_core::SplitterId::LogDetailsVertical,
                self.log_details_ratio.first_ratio(),
            ),
            (
                jbgit_core::SplitterId::LogDiffRightHorizontal,
                self.log_diff_right_ratio.first_ratio(),
            ),
            (
                jbgit_core::SplitterId::LogDiffBottomVertical,
                self.log_diff_bottom_ratio.first_ratio(),
            ),
            (
                jbgit_core::SplitterId::CommitMainHorizontal,
                self.commit_ratio.first_ratio(),
            ),
            (
                jbgit_core::SplitterId::CommitLeftVertical,
                self.commit_left_ratio.first_ratio(),
            ),
            (
                jbgit_core::SplitterId::StashMainHorizontal,
                self.stash_ratio.first_ratio(),
            ),
            (
                jbgit_core::SplitterId::StashPreviewVertical,
                self.stash_preview_ratio.first_ratio(),
            ),
            (
                jbgit_core::SplitterId::ConsoleMainHorizontal,
                self.console_ratio.first_ratio(),
            ),
            (
                jbgit_core::SplitterId::FileHistoryHorizontal,
                self.file_history_ratio.first_ratio(),
            ),
            (
                jbgit_core::SplitterId::FileHistoryVertical,
                self.file_history_vertical_ratio.first_ratio(),
            ),
            (
                jbgit_core::SplitterId::ReflogHorizontal,
                self.reflog_ratio.first_ratio(),
            ),
            (
                jbgit_core::SplitterId::ReflogVertical,
                self.reflog_vertical_ratio.first_ratio(),
            ),
            (
                jbgit_core::SplitterId::ReflogRightVertical,
                self.reflog_right_ratio.first_ratio(),
            ),
        ]
    }
}

impl JbgitConfig {
    /// Merge an optional partial override on top of self.
    pub fn merge_overlay(&mut self, overlay: &JbgitConfigOverlay) {
        if let Some(general_sec) = &overlay.general {
            if let Some(lang) = &general_sec.language {
                self.general.language = lang.clone();
            }
            if let Some(tab) = general_sec.default_tab {
                self.general.default_tab = tab;
            }
            if let Some(flv) = &general_sec.flavor {
                self.general.flavor = flv.clone();
            }
        }
        if let Some(git_sec) = &overlay.git
            && let Some(exe) = &git_sec.executable
        {
            self.git.executable = Some(exe.clone()).filter(|s| !s.trim().is_empty());
        }
        if let Some(commit_sec) = &overlay.commit {
            if let Some(warn) = commit_sec.warn_crlf {
                self.commit.warn_crlf = warn;
            }
            if let Some(v) = commit_sec.group_by_dir {
                self.commit.group_by_dir = v;
            }
            if let Some(v) = commit_sec.show_ignored {
                self.commit.show_ignored = v;
            }
            if let Some(v) = commit_sec.signoff {
                self.commit.signoff = v;
            }
            if let Some(v) = commit_sec.run_hooks {
                self.commit.run_hooks = v;
            }
            if let Some(v) = commit_sec.gpg_sign {
                self.commit.gpg_sign = v;
            }
        }
        if let Some(km) = &overlay.keymap {
            if let Some(p) = &km.preset {
                self.keymap.preset = p.clone();
            }
            if let Some(lines) = km.footer_max_lines {
                self.keymap.footer_max_lines = lines;
            }
            if let Some(tss) = km.tree_speed_search {
                self.keymap.tree_speed_search = Some(tss);
            }
        }
        if let Some(gr) = &overlay.graph {
            if let Some(b) = gr.backend {
                self.graph.backend = b;
            }
            if let Some(g) = g_mode(gr.glyph_mode) {
                self.graph.glyph_mode = g;
            }
            if let Some(c) = gr.compact_refs {
                self.graph.compact_refs = c;
            }
        }
        if let Some(log) = &overlay.log {
            if let Some(v) = log.diff_dock {
                self.log.diff_dock = v;
            }
            if let Some(v) = log.diff_preview {
                self.log.diff_preview = v;
            }
            if let Some(v) = log.branches_pane {
                self.log.branches_pane = v;
            }
            if let Some(v) = log.group_changes_by_dir {
                self.log.group_changes_by_dir = v;
            }
            if let Some(only_affected) = log.show_only_affected_changes {
                self.log.show_only_affected_changes = only_affected;
            }
            if let Some(v) = log.highlight_my_commits {
                self.log.highlight_my_commits = v;
            }
            if let Some(v) = log.highlight_cherry_picked {
                self.log.highlight_cherry_picked = v;
            }
            if let Some(v) = log.show_author_column {
                self.log.show_author_column = v;
            }
            if let Some(v) = log.show_date_column {
                self.log.show_date_column = v;
            }
            if let Some(v) = log.align_labels_right {
                self.log.align_labels_right = v;
            }
            if let Some(v) = log.linear_bek {
                self.log.linear_bek = v;
            }
            if let Some(v) = log.show_tag_names {
                self.log.show_tag_names = v;
            }
            if let Some(v) = log.show_long_edges {
                self.log.show_long_edges = v;
            }
            if let Some(v) = log.sort_type {
                self.log.sort_type = v;
            }
            if let Some(v) = log.first_parent_only {
                self.log.first_parent_only = v;
            }
            if let Some(v) = log.highlight_current_branch {
                self.log.highlight_current_branch = v;
            }
            if let Some(v) = log.highlight_merges {
                self.log.highlight_merges = v;
            }
            if let Some(v) = log.show_hash_column {
                self.log.show_hash_column = v;
            }
            if let Some(v) = log.show_signature_column {
                self.log.show_signature_column = v;
            }
            if let Some(v) = log.relative_dates {
                self.log.relative_dates = v;
            }
            if let Some(v) = log.use_author_date {
                self.log.use_author_date = v;
            }
        }
        if let Some(df) = &overlay.diff {
            if let Some(sh) = df.syntax_highlight {
                self.diff.syntax_highlight = sh;
            }
            if let Some(ts) = df.tab_size {
                self.diff.tab_size = ts.max(1);
            }
            if let Some(cl) = df.context_lines {
                self.diff.context_lines = cl;
            }
            if let Some(ws) = df.whitespace {
                self.diff.whitespace = ws;
            }
            if let Some(sw) = df.soft_wrap {
                self.diff.soft_wrap = sw;
            }
            if let Some(sbs) = df.side_by_side {
                self.diff.side_by_side = sbs;
            }
        }
        if let Some(ann) = &overlay.annotate {
            if let Some(iw) = ann.ignore_whitespace {
                self.annotate.ignore_whitespace = iw;
            }
            if let Some(dm) = ann.detect_moves {
                self.annotate.detect_moves = dm;
            }
            if let Some(pcd) = ann.prefer_commit_date {
                self.annotate.prefer_commit_date = pcd;
            }
            if let Some(gw) = ann.gutter_width {
                self.annotate.gutter_width = gw.clamp(16, 60);
            }
            if let Some(cm) = ann.color_mode {
                self.annotate.color_mode = cm;
            }
            if let Some(v) = ann.show_hash {
                self.annotate.show_hash = v;
            }
            if let Some(v) = ann.show_author {
                self.annotate.show_author = v;
            }
            if let Some(v) = ann.show_date {
                self.annotate.show_date = v;
            }
        }
        if let Some(push) = &overlay.push
            && let Some(pb) = &push.protected_branches
        {
            self.push.protected_branches = pb.clone();
        }
        if let Some(wt) = &overlay.worktree {
            if let Some(dp) = &wt.default_parent {
                self.worktree.default_parent = Some(dp.clone()).filter(|p| !p.trim().is_empty());
            }
            if let Some(sc) = &wt.setup_command {
                self.worktree.setup_command = Some(sc.clone()).filter(|p| !p.trim().is_empty());
            }
        }
        if let Some(up) = &overlay.update {
            if let Some(m) = up.mode {
                self.update.mode = m;
            }
            if let Some(s) = up.save_changes {
                self.update.save_changes = s;
            }
            if let Some(o) = up.update_other_branches {
                self.update.update_other_branches = o;
            }
        }
        if let Some(lo) = &overlay.layout {
            if let Some(width) = lo.scrollbar_width {
                self.layout.scrollbar_width = width;
            }
            if let Some(r) = lo.log_ratio {
                self.layout.log_ratio = r;
            }
            for (dst, src) in [
                (&mut self.layout.log_details_ratio, lo.log_details_ratio),
                (
                    &mut self.layout.log_diff_right_ratio,
                    lo.log_diff_right_ratio,
                ),
                (
                    &mut self.layout.log_diff_bottom_ratio,
                    lo.log_diff_bottom_ratio,
                ),
                (&mut self.layout.commit_ratio, lo.commit_ratio),
                (&mut self.layout.commit_left_ratio, lo.commit_left_ratio),
                (&mut self.layout.stash_ratio, lo.stash_ratio),
                (&mut self.layout.stash_preview_ratio, lo.stash_preview_ratio),
                (&mut self.layout.console_ratio, lo.console_ratio),
                (&mut self.layout.file_history_ratio, lo.file_history_ratio),
                (
                    &mut self.layout.file_history_vertical_ratio,
                    lo.file_history_vertical_ratio,
                ),
                (&mut self.layout.reflog_ratio, lo.reflog_ratio),
                (
                    &mut self.layout.reflog_vertical_ratio,
                    lo.reflog_vertical_ratio,
                ),
                (&mut self.layout.reflog_right_ratio, lo.reflog_right_ratio),
            ] {
                if let Some(r) = src {
                    *dst = r;
                }
            }
        }
        if let Some(perf) = &overlay.performance {
            if let Some(n) = perf.large_index_entries {
                self.performance.large_index_entries = n;
            }
            if let Some(m) = perf.worktree_renames {
                self.performance.worktree_renames = m;
            }
            if let Some(m) = perf.recurse_untracked_dirs {
                self.performance.recurse_untracked_dirs = m;
            }
            if let Some(b) = perf.load_commit_bodies {
                self.performance.load_commit_bodies = b;
            }
        }
    }
}

fn g_mode(v: Option<GlyphModePref>) -> Option<GlyphModePref> {
    v
}

/// Partial overlay for parsing user config files that may omit sections/keys.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JbgitConfigOverlay {
    pub general: Option<GeneralSectionOverlay>,
    pub git: Option<GitSectionOverlay>,
    pub commit: Option<CommitSectionOverlay>,
    pub keymap: Option<KeymapSectionOverlay>,
    pub graph: Option<GraphSectionOverlay>,
    pub log: Option<LogSectionOverlay>,
    pub diff: Option<DiffSectionOverlay>,
    pub annotate: Option<AnnotateSectionOverlay>,
    pub push: Option<PushSectionOverlay>,
    pub update: Option<UpdateSectionOverlay>,
    pub worktree: Option<WorktreeSectionOverlay>,
    pub layout: Option<LayoutSectionOverlay>,
    pub performance: Option<PerformanceSectionOverlay>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LogSectionOverlay {
    #[serde(default, deserialize_with = "deserialize_opt_string_pref")]
    pub diff_dock: Option<DiffDockPref>,
    pub diff_preview: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_opt_string_pref")]
    pub branches_pane: Option<BranchesPanePref>,
    pub group_changes_by_dir: Option<bool>,
    pub show_only_affected_changes: Option<bool>,
    pub highlight_my_commits: Option<bool>,
    pub highlight_cherry_picked: Option<bool>,
    pub show_author_column: Option<bool>,
    pub show_date_column: Option<bool>,
    pub align_labels_right: Option<bool>,
    pub linear_bek: Option<bool>,
    pub show_tag_names: Option<bool>,
    pub show_long_edges: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_opt_string_pref")]
    pub sort_type: Option<LogSortTypePref>,
    pub first_parent_only: Option<bool>,
    pub highlight_current_branch: Option<bool>,
    pub highlight_merges: Option<bool>,
    pub show_hash_column: Option<bool>,
    pub show_signature_column: Option<bool>,
    pub relative_dates: Option<bool>,
    pub use_author_date: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeymapSectionOverlay {
    pub preset: Option<KeymapPreset>,
    pub footer_max_lines: Option<u16>,
    pub tree_speed_search: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateSectionOverlay {
    pub mode: Option<UpdateModePref>,
    pub save_changes: Option<bool>,
    pub update_other_branches: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorktreeSectionOverlay {
    pub default_parent: Option<String>,
    pub setup_command: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GitSectionOverlay {
    pub executable: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CommitSectionOverlay {
    pub warn_crlf: Option<bool>,
    pub group_by_dir: Option<bool>,
    pub show_ignored: Option<bool>,
    pub signoff: Option<bool>,
    pub run_hooks: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_opt_string_pref")]
    pub gpg_sign: Option<CommitGpgSignPref>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PushSectionOverlay {
    pub protected_branches: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnnotateSectionOverlay {
    pub ignore_whitespace: Option<bool>,
    pub detect_moves: Option<MoveDetectionPref>,
    pub prefer_commit_date: Option<bool>,
    pub gutter_width: Option<usize>,
    #[serde(default, deserialize_with = "deserialize_opt_string_pref")]
    pub color_mode: Option<AnnotateColorModePref>,
    pub show_hash: Option<bool>,
    pub show_author: Option<bool>,
    pub show_date: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PerformanceSectionOverlay {
    pub large_index_entries: Option<usize>,
    pub worktree_renames: Option<StatusScanModePref>,
    pub recurse_untracked_dirs: Option<StatusScanModePref>,
    pub load_commit_bodies: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeneralSectionOverlay {
    pub language: Option<LanguagePref>,
    pub default_tab: Option<DefaultTab>,
    pub flavor: Option<ThemeFlavor>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GraphSectionOverlay {
    pub backend: Option<GraphBackendPref>,
    pub glyph_mode: Option<GlyphModePref>,
    pub compact_refs: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiffSectionOverlay {
    pub syntax_highlight: Option<bool>,
    pub tab_size: Option<usize>,
    pub context_lines: Option<usize>,
    pub whitespace: Option<WhitespaceModePref>,
    pub soft_wrap: Option<bool>,
    pub side_by_side: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LayoutSectionOverlay {
    #[serde(default, deserialize_with = "deserialize_opt_string_pref")]
    pub scrollbar_width: Option<ScrollbarWidth>,
    #[serde(default, deserialize_with = "deserialize_opt_triple_ratio")]
    pub log_ratio: Option<TripleRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub log_details_ratio: Option<PairRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub log_diff_right_ratio: Option<PairRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub log_diff_bottom_ratio: Option<PairRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub commit_ratio: Option<PairRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub commit_left_ratio: Option<PairRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub stash_ratio: Option<PairRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub stash_preview_ratio: Option<PairRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub console_ratio: Option<PairRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub file_history_ratio: Option<PairRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub file_history_vertical_ratio: Option<PairRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub reflog_ratio: Option<PairRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub reflog_vertical_ratio: Option<PairRatio>,
    #[serde(default, deserialize_with = "deserialize_opt_pair_ratio")]
    pub reflog_right_ratio: Option<PairRatio>,
}
