//! Darcula syntax highlighting for `FrameDiffPreview` via `syntect`.

use std::cell::RefCell;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use jbgit_core::{
    DiffHunk, DiffLine, DiffLineKind, FileDiff, MAX_DIFF_FILE_BYTES, paired_line_in_hunk,
};
use jbgit_engine::ThreeDocStageDiff;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use rustc_hash::FxHashMap;
use syntect::easy::HighlightLines;
use syntect::highlighting::{
    Color as SynColor, FontStyle, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings,
};
use syntect::parsing::{SyntaxDefinition, SyntaxReference, SyntaxSet};
use unicode_width::UnicodeWidthChar;

use crate::theme::{Rgb, SyntaxPalette, to_color};

/// Lines longer than 2 KiB skip `syntect` tokenization to avoid `fancy-regex` backtracking stalls
/// on minified JS/JSON/SVG bundles.
pub const MAX_SYNTAX_LINE_BYTES: usize = 2048;

const CHECK_CANCEL_EVERY_LINES: usize = 64;

fn syn_rgb((r, g, b): Rgb) -> SynColor {
    SynColor { r, g, b, a: 0xFF }
}

fn scope_rule(selectors: &str, fg: Option<Rgb>, font_style: Option<FontStyle>) -> ThemeItem {
    ThemeItem {
        scope: ScopeSelectors::from_str(selectors)
            .unwrap_or_else(|e| panic!("invalid TextMate scope selector `{selectors}`: {e:?}")),
        style: StyleModifier {
            foreground: fg.map(syn_rgb),
            background: None,
            font_style,
        },
    }
}

/// Builds a `syntect` TextMate [`Theme`] from a semantic [`SyntaxPalette`],
/// covering modern web/frontend, systems, scripting, config, and Markdown scopes.
pub fn build_syntect_theme(palette: &SyntaxPalette) -> Theme {
    let settings = ThemeSettings {
        foreground: Some(syn_rgb(palette.foreground)),
        background: Some(syn_rgb(palette.background)),
        ..ThemeSettings::default()
    };
    let scopes = vec![
        // Comments (italic)
        scope_rule(
            "comment, punctuation.definition.comment",
            Some(palette.comment),
            Some(FontStyle::ITALIC),
        ),
        // Strings & symbols
        scope_rule("string, constant.other.symbol", Some(palette.string), None),
        // Numeric / language / character constants, escape sequences & regexes
        scope_rule(
            "constant.numeric, constant.language, constant.character, constant.character.escape, string.regexp",
            Some(palette.constant),
            None,
        ),
        // Keywords & storage modifiers
        scope_rule(
            "keyword, storage.type, storage.modifier",
            Some(palette.keyword),
            None,
        ),
        // Functions, calls & macros
        scope_rule(
            "entity.name.function, support.function, meta.function-call, support.macro, entity.name.macro",
            Some(palette.function),
            None,
        ),
        // HTML / XML / JSX / TSX tags
        scope_rule(
            "entity.name.tag, punctuation.definition.tag",
            Some(palette.tag),
            None,
        ),
        // Types, classes, interfaces, structs, enums, traits & React/JSX components
        scope_rule(
            "entity.name.type, entity.name.struct, entity.name.enum, entity.name.trait, entity.name.class, entity.name.interface, entity.other.inherited-class, support.type, support.class, support.class.component",
            Some(palette.type_name),
            None,
        ),
        // Parameters, members & constant references
        scope_rule(
            "variable.parameter, variable.other.member, support.constant",
            Some(palette.variable),
            None,
        ),
        // HTML / JSX / TSX attributes & CSS class/id selectors
        scope_rule("entity.other.attribute-name", Some(palette.attribute), None),
        // JSON / YAML / TOML / CSS / JS object property keys & config section headers
        scope_rule(
            "support.type.property-name, meta.object-literal.key, meta.mapping.key string, meta.mapping.key, entity.name.tag.yaml, entity.name.tag.toml, entity.name.table, entity.name.section, variable.other.key, keyword.key",
            Some(palette.property),
            None,
        ),
        // Decorators & annotations
        scope_rule(
            "meta.decorator, meta.annotation, punctuation.definition.annotation, storage.type.annotation, entity.name.function.decorator",
            Some(palette.decorator),
            None,
        ),
        // Markdown headings, emphasis, inline/fenced code, links & blockquotes
        scope_rule(
            "markup.heading, entity.name.section.markdown",
            Some(palette.markup_heading),
            Some(FontStyle::BOLD),
        ),
        scope_rule("markup.bold", None, Some(FontStyle::BOLD)),
        scope_rule("markup.italic", None, Some(FontStyle::ITALIC)),
        scope_rule("markup.raw, markup.inline.raw", Some(palette.string), None),
        scope_rule(
            "markup.underline.link",
            Some(palette.markup_link),
            Some(FontStyle::UNDERLINE),
        ),
        scope_rule(
            "markup.quote",
            Some(palette.comment),
            Some(FontStyle::ITALIC),
        ),
    ];
    Theme {
        name: Some("jbgit".to_string()),
        author: None,
        settings,
        scopes,
    }
}

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static POWERSHELL_SYNTAX_SET: OnceLock<Option<SyntaxSet>> = OnceLock::new();
static THEME_CACHE: OnceLock<Mutex<FxHashMap<SyntaxPalette, Arc<Theme>>>> = OnceLock::new();

fn syntax_set() -> &'static SyntaxSet {
    SYNTAX_SET.get_or_init(two_face::syntax::extra_newlines)
}

fn powershell_fallback_syntax_set() -> Option<&'static SyntaxSet> {
    POWERSHELL_SYNTAX_SET
        .get_or_init(|| {
            let ps_syntax =
                SyntaxDefinition::load_from_str(POWERSHELL_FALLBACK_SYNTAX, true, None).ok()?;
            let mut builder = syntect::parsing::SyntaxSetBuilder::new();
            builder.add_plain_text_syntax();
            builder.add(ps_syntax);
            Some(builder.build())
        })
        .as_ref()
}

fn has_powershell_extension(path: &str) -> bool {
    let file_name = path
        .split(['/', '\\'])
        .rfind(|seg| !seg.is_empty())
        .unwrap_or("");
    let stem = file_name.trim_start_matches('.');
    if let Some((prefix, ext)) = stem.rsplit_once('.')
        && !prefix.is_empty()
    {
        return matches!(ext.to_ascii_lowercase().as_str(), "ps1" | "psm1" | "psd1");
    }
    false
}

fn resolve_syntax(
    path: &str,
    first_line: Option<&str>,
) -> (&'static SyntaxSet, &'static SyntaxReference) {
    let ss = syntax_set();
    // 1. Path rules on primary bundle
    if let Some(syn) = find_syntax_by_path(ss, path) {
        return (ss, syn);
    }
    // 2. Path rules on lazy PowerShell fallback (beats shebang, never shadows primary bundle)
    if has_powershell_extension(path)
        && let Some(ps_ss) = powershell_fallback_syntax_set()
        && let Some(ps_syn) = find_syntax_by_path(ps_ss, path)
    {
        return (ps_ss, ps_syn);
    }
    // 3. Shebang rules on primary bundle
    if let Some(syn) = find_syntax_by_first_line(ss, first_line) {
        return (ss, syn);
    }
    // 4. Shebang rules on lazy PowerShell fallback
    if first_line.is_some_and(|l| l.starts_with("#!") && l.contains("pwsh"))
        && let Some(ps_ss) = powershell_fallback_syntax_set()
        && let Some(ps_syn) = find_syntax_by_first_line(ps_ss, first_line)
    {
        return (ps_ss, ps_syn);
    }
    // 5. Plain Text fallback
    (ss, ss.find_syntax_plain_text())
}

fn cached_syntect_theme(palette: &SyntaxPalette) -> Arc<Theme> {
    let cache = THEME_CACHE.get_or_init(|| Mutex::new(FxHashMap::default()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(theme) = guard.get(palette) {
        return Arc::clone(theme);
    }
    if guard.len() >= 16 {
        guard.clear();
    }
    let theme = Arc::new(build_syntect_theme(palette));
    guard.insert(*palette, Arc::clone(&theme));
    theme
}

/// Lightweight `fancy-regex`-compatible PowerShell grammar used as a fallback
/// when `two-face`'s `syntect-fancy` bundle omits the upstream Oniguruma-only
/// PowerShell syntax.
const POWERSHELL_FALLBACK_SYNTAX: &str = r#"%YAML 1.2
---
name: PowerShell
file_extensions:
  - ps1
  - psm1
  - psd1
first_line_match: '^#!.*\bpwsh\b'
scope: source.powershell
contexts:
  main:
    - match: '<#'
      scope: punctuation.definition.comment.powershell
      push: block-comment
    - match: '#.*$'
      scope: comment.line.number-sign.powershell
    - match: '"'
      scope: punctuation.definition.string.begin.powershell
      push: double-quoted-string
    - match: "'"
      scope: punctuation.definition.string.begin.powershell
      push: single-quoted-string
    - match: '(?i)\b(function|filter|workflow|class|enum|param|begin|process|end|dynamicparam)\b'
      scope: storage.type.powershell
    - match: '(?i)\b(if|elseif|else|switch|for|foreach|while|do|until|break|continue|return|try|catch|finally|throw|trap|exit|in|using)\b'
      scope: keyword.control.powershell
    - match: '(?i)(-(?:eq|ne|gt|ge|lt|le|like|notlike|match|notmatch|contains|notcontains|in|notin|replace|split|join|and|or|xor|not|is|isnot|as|f))\b'
      scope: keyword.operator.powershell
    - match: '(?i)\$(?:true|false|null)\b'
      scope: constant.language.powershell
    - match: '\$\{[^}]+\}|\$[A-Za-z_][A-Za-z0-9_:]*'
      scope: variable.other.powershell
    - match: '\[[A-Za-z_][A-Za-z0-9_.\[\],]*\]'
      scope: entity.name.type.powershell
    - match: '\b[A-Z][A-Za-z]+-[A-Z][A-Za-z0-9]+\b'
      scope: support.function.powershell
    - match: '\b0x[0-9A-Fa-f]+\b|\b\d+(?:\.\d+)?\b'
      scope: constant.numeric.powershell
  block-comment:
    - meta_scope: comment.block.powershell
    - match: '#>'
      scope: punctuation.definition.comment.powershell
      pop: true
  double-quoted-string:
    - meta_scope: string.quoted.double.powershell
    - match: '`.'
      scope: constant.character.escape.powershell
    - match: '\$[A-Za-z_][A-Za-z0-9_:]*'
      scope: variable.other.powershell
    - match: '"'
      scope: punctuation.definition.string.end.powershell
      pop: true
  single-quoted-string:
    - meta_scope: string.quoted.single.powershell
    - match: "''"
      scope: constant.character.escape.powershell
    - match: "'"
      scope: punctuation.definition.string.end.powershell
      pop: true
"#;

/// Pre-warms bundled syntax grammars & default Darcula theme off the UI thread at startup.
pub fn warmup_syntax_assets() {
    let _ = syntax_set();
    let _ = cached_syntect_theme(&SyntaxPalette::darcula());
}

fn find_syntax_by_filename_pattern<'a>(
    ss: &'a SyntaxSet,
    file_name: &str,
) -> Option<&'a syntect::parsing::SyntaxReference> {
    let lower = file_name.to_ascii_lowercase();
    if lower == "dockerfile"
        || lower.starts_with("dockerfile.")
        || lower.starts_with("containerfile")
    {
        return ss
            .find_syntax_by_name("Dockerfile")
            .or_else(|| ss.find_syntax_by_extension("Dockerfile"));
    }
    if lower == "gnumakefile" || lower.starts_with("gnumakefile.") || lower.starts_with("makefile.")
    {
        return ss
            .find_syntax_by_name("Makefile")
            .or_else(|| ss.find_syntax_by_extension("Makefile"));
    }
    if lower == ".env" || lower.starts_with(".env.") {
        return ss
            .find_syntax_by_name("DotENV")
            .or_else(|| ss.find_syntax_by_extension("env"))
            .or_else(|| ss.find_syntax_by_extension("sh"));
    }
    match lower.as_str() {
        "cargo.lock" | "poetry.lock" | "pipfile" => ss.find_syntax_by_extension("toml"),
        "pipfile.lock" | "composer.lock" | ".eslintrc" | ".prettierrc" | ".babelrc" => {
            ss.find_syntax_by_extension("json")
        }
        "justfile" | ".justfile" => ss
            .find_syntax_by_name("Just")
            .or_else(|| ss.find_syntax_by_extension("just"))
            .or_else(|| ss.find_syntax_by_name("Makefile")),
        ".zshrc" | ".zprofile" | ".zshenv" | ".zlogin" | ".zlogout" => ss
            .find_syntax_by_extension("zsh")
            .or_else(|| ss.find_syntax_by_extension("sh")),
        ".editorconfig" | ".gitconfig" => ss
            .find_syntax_by_extension(lower.trim_start_matches('.'))
            .or_else(|| ss.find_syntax_by_extension("ini")),
        "vagrantfile" | "brewfile" | "podfile" | "fastfile" => ss.find_syntax_by_extension("rb"),
        _ if lower == "jenkinsfile" || lower.starts_with("jenkinsfile.") => {
            ss.find_syntax_by_extension("groovy")
        }
        _ => None,
    }
}

fn extension_alias(ext_lower: &str) -> Option<&'static str> {
    match ext_lower {
        "jsx" => Some("tsx"),
        "mts" | "cts" => Some("ts"),
        "mjs" | "cjs" => Some("js"),
        "jsonc" | "json5" | "webmanifest" => Some("json"),
        "mdx" => Some("md"),
        "kts" => Some("kt"),
        "dockerfile" | "containerfile" => Some("Dockerfile"),
        "conf" | "cfg" | "editorconfig" | "gitconfig" => Some("ini"),
        "zsh" | "zprofile" | "zshrc" | "zshenv" => Some("sh"),
        _ => None,
    }
}

fn find_syntax_by_path<'a>(ss: &'a SyntaxSet, path: &str) -> Option<&'a SyntaxReference> {
    let file_name = path
        .split(['/', '\\'])
        .rfind(|seg| !seg.is_empty())
        .unwrap_or("");

    if !file_name.is_empty() {
        // 1. Exact full filename match (handles Makefile, Gemfile, .bashrc, CMakeLists.txt, etc.)
        if let Some(syn) = ss.find_syntax_by_extension(file_name) {
            return Some(syn);
        }

        // 2. Common filename / prefix aliases (Dockerfile.*, Makefile.*, .env.*, Cargo.lock, etc.)
        if let Some(syn) = find_syntax_by_filename_pattern(ss, file_name) {
            return Some(syn);
        }

        let stem_for_ext = file_name.trim_start_matches('.');
        if let Some(dot2) = stem_for_ext.rfind('.')
            && dot2 > 0
            && dot2 + 1 < stem_for_ext.len()
        {
            // 3. Compound extension match (e.g. d.ts, html.erb, blade.php)
            if let Some(dot1) = stem_for_ext[..dot2].rfind('.')
                && dot1 + 1 < dot2
            {
                let compound = &stem_for_ext[dot1 + 1..];
                if let Some(syn) = ss.find_syntax_by_extension(compound) {
                    return Some(syn);
                }
            }

            // 4. Single extension exact match
            let ext = &stem_for_ext[dot2 + 1..];
            if let Some(syn) = ss.find_syntax_by_extension(ext) {
                return Some(syn);
            }

            // 5. Modern extension alias table (fallback only; never shadows exact grammar defs)
            let ext_lower = ext.to_ascii_lowercase();
            if let Some(alias) = extension_alias(&ext_lower)
                && let Some(syn) = ss
                    .find_syntax_by_extension(alias)
                    .or_else(|| ss.find_syntax_by_name(alias))
            {
                return Some(syn);
            }
        }
    }
    None
}

fn find_syntax_by_first_line<'a>(
    ss: &'a SyntaxSet,
    first_line: Option<&str>,
) -> Option<&'a SyntaxReference> {
    let line = first_line?;
    if !line.is_empty() && line.len() <= MAX_SYNTAX_LINE_BYTES {
        ss.find_syntax_by_first_line(line)
    } else {
        None
    }
}

#[cfg(test)]
fn find_syntax<'a>(ss: &'a SyntaxSet, path: &str, first_line: Option<&str>) -> &'a SyntaxReference {
    find_syntax_by_path(ss, path)
        .or_else(|| find_syntax_by_first_line(ss, first_line))
        .unwrap_or_else(|| ss.find_syntax_plain_text())
}

/// One highlighted token within a diff line: byte range + optional fg + font style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntaxToken {
    pub start: usize,
    pub end: usize,
    pub fg: (u8, u8, u8),
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

fn collect_syntax_tokens(
    ranges: Vec<(syntect::highlighting::Style, &str)>,
    max_len: usize,
) -> Vec<SyntaxToken> {
    let mut pos = 0usize;
    let mut toks = Vec::with_capacity(ranges.len());
    for (style, text) in ranges {
        let end = (pos + text.len()).min(max_len);
        if end > pos {
            toks.push(SyntaxToken {
                start: pos,
                end,
                fg: (style.foreground.r, style.foreground.g, style.foreground.b),
                bold: style.font_style.contains(FontStyle::BOLD),
                italic: style.font_style.contains(FontStyle::ITALIC),
                underline: style.font_style.contains(FontStyle::UNDERLINE),
            });
        }
        pos = end;
        if pos >= max_len {
            break;
        }
    }
    toks
}

/// Pre-highlighted tokens for every line of every hunk in a [`FileDiff`].
#[derive(Debug, Clone, Default)]
pub struct HighlightedDiff {
    pub hunks: Vec<Vec<Vec<SyntaxToken>>>,
}

impl HighlightedDiff {
    #[cfg(test)]
    pub fn build(diff: &FileDiff) -> Self {
        Self::build_cancellable_file(diff, &AtomicBool::new(false)).unwrap_or_default()
    }

    pub fn build_cancellable_file(diff: &FileDiff, cancel: &AtomicBool) -> Option<Self> {
        Self::build_cancellable_file_with_palette(diff, &SyntaxPalette::darcula(), cancel)
    }

    pub fn build_cancellable_file_with_palette(
        diff: &FileDiff,
        palette: &SyntaxPalette,
        cancel: &AtomicBool,
    ) -> Option<Self> {
        Self::build_cancellable_hunks_with_palette(
            &diff.key.path,
            diff.hunks.iter(),
            diff.hunks.len(),
            palette,
            cancel,
        )
    }

    pub fn build_cancellable_stage_with_palette(
        diff: &ThreeDocStageDiff,
        palette: &SyntaxPalette,
        cancel: &AtomicBool,
    ) -> Option<Self> {
        Self::build_cancellable_hunks_with_palette(
            &diff.key.path,
            diff.hunks.iter().map(|h| &h.hunk),
            diff.hunks.len(),
            palette,
            cancel,
        )
    }

    pub fn build_cancellable_hunks_with_palette<'a>(
        path: &str,
        hunks_iter: impl IntoIterator<Item = &'a DiffHunk>,
        hunk_count: usize,
        palette: &SyntaxPalette,
        cancel: &AtomicBool,
    ) -> Option<Self> {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let theme = cached_syntect_theme(palette);
        let mut hunks_iter = hunks_iter.into_iter().peekable();
        let first_line = hunks_iter.peek().and_then(|first_hunk| {
            let extract = |pred: fn(&DiffLine) -> bool| {
                first_hunk
                    .lines
                    .iter()
                    .find(|l| l.kind != DiffLineKind::NoNewline && pred(l))
                    .map(|l| l.text.trim_end_matches('\r'))
                    .filter(|l| !l.is_empty() && l.len() <= MAX_SYNTAX_LINE_BYTES)
            };
            extract(|l| l.new_lineno == Some(1)).or_else(|| extract(|l| l.old_lineno == Some(1)))
        });
        let (ss, syntax) = resolve_syntax(path, first_line);

        let mut hunks = Vec::with_capacity(hunk_count);
        let mut line_buf = String::with_capacity(256);

        for hunk in hunks_iter {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            // Only allocate/advance `hl_old` when the hunk contains deletions, and stop
            // advancing it on Context lines past the last deletion in that hunk.
            let last_deleted_idx = hunk
                .lines
                .iter()
                .rposition(|l| l.kind == DiffLineKind::Deleted);
            let mut hl_old = last_deleted_idx.map(|_| HighlightLines::new(syntax, &theme));
            let mut hl_new = HighlightLines::new(syntax, &theme);
            let mut line_tokens = Vec::with_capacity(hunk.lines.len());

            for (line_idx, line) in hunk.lines.iter().enumerate() {
                if line_idx % CHECK_CANCEL_EVERY_LINES == 0 && cancel.load(Ordering::Relaxed) {
                    return None;
                }
                if line.kind == DiffLineKind::NoNewline || line.text.len() > MAX_SYNTAX_LINE_BYTES {
                    line_tokens.push(Vec::new());
                    continue;
                }

                line_buf.clear();
                line_buf.push_str(&line.text);
                line_buf.push('\n');

                let ranges = match line.kind {
                    DiffLineKind::Deleted => hl_old
                        .as_mut()
                        .and_then(|hl| hl.highlight_line(&line_buf, ss).ok())
                        .unwrap_or_default(),
                    DiffLineKind::Added => hl_new.highlight_line(&line_buf, ss).unwrap_or_default(),
                    DiffLineKind::Context => {
                        if let Some(last_del) = last_deleted_idx
                            && line_idx < last_del
                            && let Some(hl) = hl_old.as_mut()
                        {
                            let _ = hl.highlight_line(&line_buf, ss);
                        }
                        hl_new.highlight_line(&line_buf, ss).unwrap_or_default()
                    }
                    DiffLineKind::NoNewline => Vec::new(),
                };

                line_tokens.push(collect_syntax_tokens(ranges, line.text.len()));
            }
            hunks.push(line_tokens);
        }
        Some(Self { hunks })
    }
}

/// Pre-highlighted tokens for every line of an annotated source file.
#[derive(Debug, Clone, Default)]
pub struct HighlightedFile {
    pub lines: Vec<Vec<SyntaxToken>>,
}

impl HighlightedFile {
    pub fn build_cancellable(
        path: &str,
        content: &str,
        line_count: usize,
        cancel: &AtomicBool,
    ) -> Option<Self> {
        Self::build_cancellable_with_palette(
            path,
            content,
            line_count,
            &SyntaxPalette::darcula(),
            cancel,
        )
    }

    pub fn build_cancellable_with_palette(
        path: &str,
        content: &str,
        line_count: usize,
        palette: &SyntaxPalette,
        cancel: &AtomicBool,
    ) -> Option<Self> {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        if line_count == 0 {
            return Some(Self { lines: Vec::new() });
        }
        if content.len() > MAX_DIFF_FILE_BYTES {
            return Some(Self {
                lines: vec![Vec::new(); line_count],
            });
        }
        let theme = cached_syntect_theme(palette);
        let first_line = content
            .split('\n')
            .next()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| !l.is_empty() && l.len() <= MAX_SYNTAX_LINE_BYTES);
        let (ss, syntax) = resolve_syntax(path, first_line);
        let mut hl = HighlightLines::new(syntax, &theme);
        let mut lines = Vec::with_capacity(line_count);
        let mut line_buf = String::with_capacity(256);

        for (idx, line) in content.split('\n').enumerate() {
            if idx % CHECK_CANCEL_EVERY_LINES == 0 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            if line.len() > MAX_SYNTAX_LINE_BYTES {
                lines.push(Vec::new());
                continue;
            }
            line_buf.clear();
            line_buf.push_str(line);
            line_buf.push('\n');

            let ranges = hl.highlight_line(&line_buf, ss).unwrap_or_default();
            lines.push(collect_syntax_tokens(ranges, line.len()));
        }
        Some(Self { lines })
    }
}

/// Expands `\t` characters in `text` to column-aligned spaces at `tab_size` stops.
pub fn expand_tabs_to_stops(text: &str, tab_size: usize) -> String {
    if !text.contains('\t') {
        return text.to_string();
    }
    use unicode_width::UnicodeWidthChar;
    let tab = tab_size.clamp(1, 16);
    let mut out = String::with_capacity(text.len() + 8);
    let mut col = 0usize;
    for ch in text.chars() {
        if ch == '\t' {
            let spaces = tab - (col % tab);
            for _ in 0..spaces {
                out.push(' ');
            }
            col += spaces;
        } else {
            out.push(ch);
            col += ch.width().unwrap_or(0);
        }
    }
    out
}

/// Tokenizes one source line using `path`'s syntax grammar and `palette`
/// (for small visible windows such as the three-pane conflict merger and inline Result editor).
///
/// Results are cached in a thread-local LRU keyed by `(palette, syntax_name, line)` so
/// 60 FPS redraws never re-run `syntect` regex tokenization on unchanged lines and theme
/// switches never serve stale colors.
pub fn highlight_single_line(path: &str, line: &str, palette: &SyntaxPalette) -> Vec<SyntaxToken> {
    use std::cell::RefCell;

    thread_local! {
        static SINGLE_LINE_CACHE: RefCell<
            jbgit_core::LruCache<(SyntaxPalette, String, String), Vec<SyntaxToken>>,
        > = RefCell::new(jbgit_core::LruCache::new(2048));
    }

    if line.is_empty() || line.len() > MAX_SYNTAX_LINE_BYTES {
        return Vec::new();
    }
    let (ss, syntax) = resolve_syntax(path, None);
    if syntax.name == "Plain Text" {
        return Vec::new();
    }
    let cache_key = (*palette, syntax.name.clone(), line.to_string());
    if let Some(cached) = SINGLE_LINE_CACHE.with(|c| c.borrow_mut().get(&cache_key).cloned()) {
        return cached;
    }
    let theme = cached_syntect_theme(palette);
    let mut hl = HighlightLines::new(syntax, &theme);
    let mut buf = String::with_capacity(line.len() + 1);
    buf.push_str(line);
    buf.push('\n');
    let ranges = hl.highlight_line(&buf, ss).unwrap_or_default();
    let toks = collect_syntax_tokens(ranges, line.len());
    SINGLE_LINE_CACHE.with(|c| c.borrow_mut().insert(cache_key, toks.clone()));
    toks
}

/// Rendering parameters for a single diff line (horizontal scroll, tab-stop width,
/// word-diff highlight, and inline search match highlights).
#[derive(Debug, Clone, Copy)]
pub struct DiffLineRenderOptions<'a> {
    pub max_width: usize,
    pub tab_size: usize,
    pub horiz_scroll: usize,
    pub base: Style,
    pub word_bg: Color,
    pub search_ranges: &'a [(usize, usize)],
    pub active_search_range: Option<(usize, usize)>,
    pub search_style: Style,
    pub active_search_style: Style,
    pub true_color: bool,
}

impl<'a> DiffLineRenderOptions<'a> {
    pub fn plain(
        max_width: usize,
        tab_size: usize,
        base: Style,
        word_bg: Color,
        true_color: bool,
    ) -> Self {
        Self {
            max_width,
            tab_size,
            horiz_scroll: 0,
            base,
            word_bg,
            search_ranges: &[],
            active_search_range: None,
            search_style: base,
            active_search_style: base,
            true_color,
        }
    }
}

/// True tab-stop display width for `ch` starting at 0-based display column `col`.
#[inline]
pub fn char_display_width_at(ch: char, col: usize, tab_size: usize) -> usize {
    if ch == '\t' {
        let tab_w = tab_size.max(1);
        tab_w - (col % tab_w)
    } else {
        ch.width().unwrap_or(0)
    }
}

/// Total display column width of `text` with true tab-stop expansion.
pub fn line_display_width(text: &str, tab_size: usize) -> usize {
    let mut col = 0usize;
    for ch in text.chars() {
        col += char_display_width_at(ch, col, tab_size);
    }
    col
}

/// Number of visual rows needed to soft-wrap `text` into `max_width` display columns
/// (CJK-safe, true tab-stop aligned). Always returns at least `1`.
pub fn wrapped_line_row_count(text: &str, max_width: usize, tab_size: usize) -> usize {
    if max_width == 0 {
        return 1;
    }
    crate::text_wrap::wrap_line(text, max_width, tab_size, |_, _, _| {})
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum MatchKind {
    None,
    Word,
    Search,
    ActiveSearch,
}

struct StyleCursor<'a> {
    syntax_tokens: &'a [SyntaxToken],
    word_ranges: &'a [(usize, usize)],
    search_ranges: &'a [(usize, usize)],
    active_search_range: Option<(usize, usize)>,
    base: Style,
    word_bg: Color,
    search_style: Style,
    active_search_style: Style,
    true_color: bool,
    ti: usize,
    wi: usize,
    si: usize,
}

impl<'a> StyleCursor<'a> {
    fn new(
        syntax_tokens: &'a [SyntaxToken],
        word_ranges: &'a [(usize, usize)],
        opts: &DiffLineRenderOptions<'a>,
    ) -> Self {
        Self {
            syntax_tokens,
            word_ranges,
            search_ranges: opts.search_ranges,
            active_search_range: opts.active_search_range,
            base: opts.base,
            word_bg: opts.word_bg,
            search_style: opts.search_style,
            active_search_style: opts.active_search_style,
            true_color: opts.true_color,
            ti: 0,
            wi: 0,
            si: 0,
        }
    }

    #[inline]
    fn style_at(&mut self, pos: usize) -> Style {
        self.style_for(pos, pos + 1)
    }

    fn advance_highlights(&mut self, pos: usize) {
        while let Some(&(ws, we)) = self.word_ranges.get(self.wi) {
            if we <= pos || ws >= we {
                self.wi += 1;
            } else {
                break;
            }
        }
        while let Some(&(ss, se)) = self.search_ranges.get(self.si) {
            if se <= pos || ss >= se {
                self.si += 1;
            } else {
                break;
            }
        }
    }

    fn match_kind(&mut self, pos: usize, end: usize) -> MatchKind {
        self.advance_highlights(pos);
        if let Some((as_, ae)) = self.active_search_range
            && as_ < end
            && pos < ae
        {
            MatchKind::ActiveSearch
        } else if self
            .search_ranges
            .get(self.si)
            .is_some_and(|&(ss, se)| ss < end && pos < se)
        {
            MatchKind::Search
        } else if self
            .word_ranges
            .get(self.wi)
            .is_some_and(|&(ws, we)| ws < end && pos < we)
        {
            MatchKind::Word
        } else {
            MatchKind::None
        }
    }

    fn apply_match(&self, style: Style, kind: MatchKind) -> Style {
        match kind {
            MatchKind::None => style,
            MatchKind::Word => style.bg(self.word_bg).add_modifier(Modifier::BOLD),
            MatchKind::Search => style.patch(self.search_style),
            MatchKind::ActiveSearch => style.patch(self.active_search_style),
        }
    }

    /// A partial match styles the whole terminal glyph. Never split a
    /// grapheme between spans, which Ratatui measures independently.
    fn style_for(&mut self, pos: usize, end: usize) -> Style {
        self.style_for_with_kind(pos, end).0
    }

    fn style_for_with_kind(&mut self, pos: usize, end: usize) -> (Style, MatchKind) {
        while let Some(t) = self.syntax_tokens.get(self.ti) {
            if t.end <= pos || t.start >= t.end {
                self.ti += 1;
            } else {
                break;
            }
        }
        self.advance_highlights(pos);

        let mut style = self.base;
        if let Some(t) = self
            .syntax_tokens
            .get(self.ti)
            .filter(|t| t.start < end && pos < t.end)
        {
            style = style.fg(to_color(t.fg, self.true_color));
            if t.bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            if t.italic {
                style = style.add_modifier(Modifier::ITALIC);
            }
            if t.underline {
                style = style.add_modifier(Modifier::UNDERLINED);
            }
        }
        let mut kind = MatchKind::None;
        if self
            .word_ranges
            .get(self.wi)
            .is_some_and(|&(ws, we)| ws < end && pos < we)
        {
            style = style.bg(self.word_bg).add_modifier(Modifier::BOLD);
            kind = MatchKind::Word;
        }
        if let Some((as_, ae)) = self.active_search_range
            && as_ < end
            && pos < ae
        {
            style = self.active_search_style;
            kind = MatchKind::ActiveSearch;
        } else if self
            .search_ranges
            .get(self.si)
            .is_some_and(|&(ss, se)| ss < end && pos < se)
        {
            style = self.search_style;
            kind = MatchKind::Search;
        }
        (style, kind)
    }
}

#[inline]
fn push_styled_char(spans: &mut Vec<Span<'static>>, ch: char, style: Style) {
    if let Some(last) = spans.last_mut()
        && last.style == style
    {
        last.content.to_mut().push(ch);
        return;
    }
    let mut s = String::with_capacity(16);
    s.push(ch);
    spans.push(Span::styled(s, style));
}

#[inline]
fn push_styled_spaces(spans: &mut Vec<Span<'static>>, count: usize, style: Style) {
    if count == 0 {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.style == style
    {
        let buf = last.content.to_mut();
        for _ in 0..count {
            buf.push(' ');
        }
        return;
    }
    spans.push(Span::styled(" ".repeat(count), style));
}

/// Combines syntax foreground tokens, word-diff background ranges, and search match
/// highlights into horizontally scrolled spans aligned to true tab stops (CJK-safe).
pub fn render_diff_line_spans_opts(
    text: &str,
    syntax_tokens: &[SyntaxToken],
    word_ranges: &[(usize, usize)],
    opts: DiffLineRenderOptions<'_>,
) -> Vec<Span<'static>> {
    if opts.max_width == 0 {
        return Vec::new();
    }
    let total_w = line_display_width(text, opts.tab_size);
    let win_start = opts.horiz_scroll;
    if win_start >= total_w {
        return Vec::new();
    }
    let overflow_right = total_w > win_start.saturating_add(opts.max_width);
    if overflow_right && opts.max_width == 1 {
        return vec![Span::styled("…", opts.base)];
    }
    let win_end = if overflow_right {
        win_start.saturating_add(opts.max_width - 1)
    } else {
        win_start.saturating_add(opts.max_width)
    };

    let mut cursor = StyleCursor::new(syntax_tokens, word_ranges, &opts);
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(8);
    let mut col = 0usize;

    for (byte_idx, ch) in text.char_indices() {
        let cw = char_display_width_at(ch, col, opts.tab_size);
        let next_col = col + cw;
        if next_col <= win_start {
            col = next_col;
            continue;
        }
        if col >= win_end {
            break;
        }

        let style = cursor.style_at(byte_idx);
        if ch == '\t' {
            let vis_start = col.max(win_start);
            let vis_end = next_col.min(win_end);
            push_styled_spaces(&mut spans, vis_end.saturating_sub(vis_start), style);
        } else if col < win_start && next_col > win_start {
            // Wide CJK character straddling the left viewport edge: emit right-half space
            // so subsequent columns stay strictly aligned.
            let vis_cols = next_col.min(win_end).saturating_sub(win_start);
            push_styled_spaces(&mut spans, vis_cols, style);
        } else if next_col > win_end {
            // Wide CJK character would overflow the right edge; stop before it.
            break;
        } else {
            push_styled_char(&mut spans, ch, style);
        }
        col = next_col;
    }

    if overflow_right {
        spans.push(Span::styled("…", opts.base));
    }
    spans
}

/// Soft-wraps a diff line into visual rows of at most `opts.max_width` display columns
/// (CJK-safe, true tab-stop aligned, preserving syntax/word/search styling across wraps).
pub fn wrap_diff_line_spans_opts(
    text: &str,
    syntax_tokens: &[SyntaxToken],
    word_ranges: &[(usize, usize)],
    opts: DiffLineRenderOptions<'_>,
) -> Vec<Vec<Span<'static>>> {
    if opts.max_width == 0 || text.is_empty() {
        return vec![Vec::new()];
    }
    let mut cursor = StyleCursor::new(syntax_tokens, word_ranges, &opts);
    use unicode_segmentation::UnicodeSegmentation;
    let mut rows = vec![Vec::new()];
    let mut previous_end = 0;
    crate::text_wrap::wrap_line(text, opts.max_width, opts.tab_size, |row, start, part| {
        if row == rows.len() {
            rows.push(Vec::new());
        }
        // A collapsed separator at the margin has no cell of its own.
        // Carry its match to the first visible glyph of the next row.
        let mut paint = |offset: usize, glyph: &str| {
            let byte = start + offset;
            let end = byte + glyph.len();
            let edge = if previous_end < byte {
                cursor.match_kind(previous_end, byte)
            } else {
                MatchKind::None
            };
            let (mut style, glyph_kind) = cursor.style_for_with_kind(byte, end);
            if edge != MatchKind::None {
                if edge > glyph_kind {
                    style = cursor.apply_match(style, edge);
                }
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            previous_end = end;
            for ch in glyph.chars() {
                push_styled_char(&mut rows[row], ch, style);
            }
        };
        if part.is_ascii() {
            for i in 0..part.len() {
                paint(i, &part[i..i + 1]);
            }
        } else {
            for (offset, glyph) in part.grapheme_indices(true) {
                paint(offset, glyph);
            }
        }
    });
    rows
}

/// Combines syntax foreground tokens with word-diff background ranges and truncates
/// cleanly to `max_width` display columns.
#[cfg(test)]
pub fn render_diff_line_spans(
    text: &str,
    syntax_tokens: &[SyntaxToken],
    word_ranges: &[(usize, usize)],
    max_width: usize,
    base: Style,
    word_bg: Color,
    true_color: bool,
) -> Vec<Span<'static>> {
    render_diff_line_spans_with_tab(
        text,
        syntax_tokens,
        word_ranges,
        max_width,
        4,
        base,
        word_bg,
        true_color,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_diff_line_spans_with_tab(
    text: &str,
    syntax_tokens: &[SyntaxToken],
    word_ranges: &[(usize, usize)],
    max_width: usize,
    tab_size: usize,
    base: Style,
    word_bg: Color,
    true_color: bool,
) -> Vec<Span<'static>> {
    render_diff_line_spans_opts(
        text,
        syntax_tokens,
        word_ranges,
        DiffLineRenderOptions::plain(max_width, tab_size, base, word_bg, true_color),
    )
}

const MAX_LAZY_WORD_DIFF_ENTRIES: usize = 8_192;

pub type SharedWordRanges = Arc<[(usize, usize)]>;

#[derive(Debug)]
struct CachedLazyWordDiffs<D> {
    diff: Arc<D>,
    ranges: FxHashMap<(usize, usize), SharedWordRanges>,
}

/// Per-diff lazy inline word-diff cache shared across Unified and Split views.
#[derive(Debug)]
pub struct LazyWordDiffCache<D> {
    inner: RefCell<Option<CachedLazyWordDiffs<D>>>,
}

impl<D> Default for LazyWordDiffCache<D> {
    fn default() -> Self {
        Self {
            inner: RefCell::new(None),
        }
    }
}

impl<D> Clone for LazyWordDiffCache<D> {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl<D> LazyWordDiffCache<D> {
    fn resolve_pair(
        &self,
        diff: &Arc<D>,
        hunk_idx: usize,
        left_idx: usize,
        right_idx: usize,
        lines: &[DiffLine],
    ) -> (SharedWordRanges, SharedWordRanges) {
        let mut guard = self.inner.borrow_mut();
        let needs_reset = guard
            .as_ref()
            .is_none_or(|cached| !Arc::ptr_eq(&cached.diff, diff));
        if needs_reset {
            *guard = Some(CachedLazyWordDiffs {
                diff: Arc::clone(diff),
                ranges: FxHashMap::default(),
            });
        }
        let cached = guard.as_mut().expect("initialized above");
        if let (Some(lw), Some(rw)) = (
            cached.ranges.get(&(hunk_idx, left_idx)),
            cached.ranges.get(&(hunk_idx, right_idx)),
        ) {
            return (Arc::clone(lw), Arc::clone(rw));
        }

        let l = &lines[left_idx];
        let r = &lines[right_idx];
        let (lw, rw): (SharedWordRanges, SharedWordRanges) = if l.word_ranges.is_empty()
            && r.word_ranges.is_empty()
            && l.text != r.text
            && l.text.len() <= jbgit_core::MAX_WORD_DIFF_LINE_BYTES
            && r.text.len() <= jbgit_core::MAX_WORD_DIFF_LINE_BYTES
        {
            let (a, b) = jbgit_core::word_diff(&l.text, &r.text);
            (a.into(), b.into())
        } else {
            (Arc::from([]), Arc::from([]))
        };

        if cached.ranges.len() >= MAX_LAZY_WORD_DIFF_ENTRIES {
            cached.ranges.clear();
        }
        cached.ranges.insert((hunk_idx, left_idx), Arc::clone(&lw));
        cached.ranges.insert((hunk_idx, right_idx), Arc::clone(&rw));
        (lw, rw)
    }

    /// Returns cached lazy word ranges for a Unified row when eager `word_ranges` is empty.
    pub fn unified_ranges(
        &self,
        diff: &Arc<D>,
        hunk_idx: usize,
        line_idx: usize,
        lines: &[DiffLine],
    ) -> Option<SharedWordRanges> {
        let line = lines.get(line_idx)?;
        if !line.word_ranges.is_empty() {
            return None;
        }
        let (li, ri) = paired_line_in_hunk(lines, line_idx)?;
        if !lines[li].word_ranges.is_empty() || !lines[ri].word_ranges.is_empty() {
            return None;
        }
        let (lw, rw) = self.resolve_pair(diff, hunk_idx, li, ri, lines);
        Some(if line_idx == li { lw } else { rw })
    }

    /// Returns cached lazy word ranges for a Split row pair when eager `word_ranges` are empty.
    pub fn split_ranges(
        &self,
        diff: &Arc<D>,
        hunk_idx: usize,
        left: Option<usize>,
        right: Option<usize>,
        lines: &[DiffLine],
    ) -> (Option<SharedWordRanges>, Option<SharedWordRanges>) {
        let (Some(li), Some(ri)) = (left, right) else {
            return (None, None);
        };
        if li == ri {
            return (None, None);
        }
        let (Some(l), Some(r)) = (lines.get(li), lines.get(ri)) else {
            return (None, None);
        };
        if !l.word_ranges.is_empty() || !r.word_ranges.is_empty() {
            return (None, None);
        }
        let (lw, rw) = self.resolve_pair(diff, hunk_idx, li, ri, lines);
        (Some(lw), Some(rw))
    }

    #[cfg(test)]
    pub(crate) fn cached_entry_count(&self) -> usize {
        self.inner.borrow().as_ref().map_or(0, |c| c.ranges.len())
    }
}

#[cfg(test)]
mod tests {
    use jbgit_core::{DetailsKey, DiffContext, DiffHunk, DiffLine, FileDiffKey, Oid};

    use super::*;

    #[test]
    fn darcula_syntect_highlights_rust_keywords_and_preserves_word_bg() {
        let diff = FileDiff {
            key: FileDiffKey {
                details: DetailsKey::single(Oid::ZERO),
                path: "src/lib.rs".into(),
                old_path: None,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            hunks: vec![DiffHunk {
                header: "@@ -1,1 +1,1 @@".into(),
                lines: vec![DiffLine {
                    kind: DiffLineKind::Added,
                    old_lineno: None,
                    new_lineno: Some(1),
                    text: "fn call(omega: &str) {}".into(),
                    word_ranges: vec![(8, 13)],
                }],
            }],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        };
        let hl = HighlightedDiff::build(&diff);
        let toks = &hl.hunks[0][0];
        let fn_tok = toks.iter().find(|t| t.start == 0).unwrap();
        // `fn` gets the Darcula keyword color (#CF8E6D).
        assert_eq!(fn_tok.fg, (0xCF, 0x8E, 0x6D));

        let spans = render_diff_line_spans(
            &diff.hunks[0].lines[0].text,
            toks,
            &diff.hunks[0].lines[0].word_ranges,
            80,
            Style::default().bg(Color::Rgb(41, 68, 54)),
            Color::Rgb(55, 102, 75),
            true,
        );
        let omega = spans.iter().find(|s| s.content == "omega").unwrap();
        assert_eq!(omega.style.bg, Some(Color::Rgb(55, 102, 75)));
    }

    #[test]
    fn tab_size_expands_tabs_in_diff_spans() {
        let before = b"fn main() {\n\tlet val = alpha;\n}\n";
        let after = b"fn main() {\n\tlet val = omega;\n}\n";
        let (hunks, _) =
            jbgit_core::build_diff_hunks(before, after, 3, jbgit_core::MAX_DIFF_LINES, || false)
                .expect("diff hunks");
        let diff = FileDiff {
            key: FileDiffKey {
                details: DetailsKey::single(Oid::ZERO),
                path: "src/main.rs".into(),
                old_path: None,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            hunks,
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        };
        let hl = HighlightedDiff::build(&diff);
        let (line_idx, added) = diff.hunks[0]
            .lines
            .iter()
            .enumerate()
            .find(|(_, l)| l.kind == DiffLineKind::Added)
            .expect("added line");
        assert!(added.text.starts_with('\t'), "raw tab must be preserved");
        let word_bg = Color::Rgb(55, 102, 75);

        for (tab_size, expected_prefix) in
            [(2, "  let val = omega;"), (8, "        let val = omega;")]
        {
            for tokens in [&[][..], hl.hunks[0][line_idx].as_slice()] {
                let spans = render_diff_line_spans_with_tab(
                    &added.text,
                    tokens,
                    &added.word_ranges,
                    80,
                    tab_size,
                    Style::default(),
                    word_bg,
                    true,
                );
                let joined: String = spans.iter().map(|s| s.content.as_ref()).collect();
                assert_eq!(joined, expected_prefix);
                let omega = spans
                    .iter()
                    .find(|s| s.content == "omega")
                    .expect("omega word span");
                assert_eq!(
                    omega.style.bg,
                    Some(word_bg),
                    "word-diff bg must stay aligned at tab_size={tab_size}"
                );
            }
        }
    }

    #[test]
    fn syntax_guard_skips_long_minified_lines_and_cancels_mid_flight() {
        let make_line = |kind, text: String| DiffLine {
            kind,
            old_lineno: None,
            new_lineno: None,
            text,
            word_ranges: Vec::new(),
        };
        let minified = "const a=1;".repeat(2500); // 25 KB single line
        assert!(minified.len() > MAX_SYNTAX_LINE_BYTES);
        let diff = FileDiff {
            key: FileDiffKey {
                details: DetailsKey::single(Oid::ZERO),
                path: "bundle.min.js".into(),
                old_path: None,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            hunks: vec![DiffHunk {
                header: "@@ -1,2 +1,2 @@".into(),
                lines: vec![
                    make_line(DiffLineKind::Added, minified),
                    make_line(DiffLineKind::Added, "let normal = 42;".into()),
                ],
            }],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        };
        let hl = HighlightedDiff::build_cancellable_file(&diff, &AtomicBool::new(false)).unwrap();
        assert!(hl.hunks[0][0].is_empty(), "25KB line must skip syntect");
        assert!(
            !hl.hunks[0][1].is_empty(),
            "following normal line must still highlight"
        );

        let cancelled = AtomicBool::new(true);
        assert!(HighlightedDiff::build_cancellable_file(&diff, &cancelled).is_none());
    }

    #[test]
    fn single_stream_and_mixed_deletion_stream_produce_accurate_tokens() {
        let make_line = |kind, text: &str| DiffLine {
            kind,
            old_lineno: None,
            new_lineno: None,
            text: text.into(),
            word_ranges: Vec::new(),
        };
        let diff = FileDiff {
            key: FileDiffKey {
                details: DetailsKey::single(Oid::ZERO),
                path: "lib.rs".into(),
                old_path: None,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            hunks: vec![
                // Hunk 0: pure Context + Added (uses single hl_new stream)
                DiffHunk {
                    header: "@@ -1,2 +1,3 @@".into(),
                    lines: vec![
                        make_line(DiffLineKind::Context, "/* comment start"),
                        make_line(DiffLineKind::Added, "still comment */"),
                        make_line(DiffLineKind::Context, "fn after() {}"),
                    ],
                },
                // Hunk 1: mixed Deleted + Context trailing
                DiffHunk {
                    header: "@@ -10,3 +11,2 @@".into(),
                    lines: vec![
                        make_line(DiffLineKind::Context, "let x = 1;"),
                        make_line(DiffLineKind::Deleted, "let old_fn = true;"),
                        make_line(DiffLineKind::Added, "let new_fn = false;"),
                        make_line(DiffLineKind::Context, "return x;"),
                    ],
                },
            ],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        };
        let hl = HighlightedDiff::build(&diff);
        // `fn` in hunk 0 line 2 is highlighted as keyword, NOT comment
        let fn_tok = hl.hunks[0][2].iter().find(|t| t.start == 0).unwrap();
        assert_eq!(fn_tok.fg, (0xCF, 0x8E, 0x6D));
        // `let` in hunk 1 Deleted & Added both get keyword color
        assert_eq!(hl.hunks[1][1][0].fg, (0xCF, 0x8E, 0x6D));
        assert_eq!(hl.hunks[1][2][0].fg, (0xCF, 0x8E, 0x6D));
    }

    #[test]
    fn lazy_word_diff_cache_covers_unified_and_split_and_invalidates_on_diff_change() {
        let make_line = |kind, text: &str| DiffLine {
            kind,
            old_lineno: None,
            new_lineno: None,
            text: text.into(),
            word_ranges: Vec::new(),
        };
        let diff1 = Arc::new(FileDiff {
            key: FileDiffKey {
                details: DetailsKey::single(Oid::ZERO),
                path: "src/lib.rs".into(),
                old_path: None,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            hunks: vec![DiffHunk {
                header: "@@ -1,3 +1,3 @@".into(),
                lines: vec![
                    make_line(DiffLineKind::Context, "fn demo() {"),
                    make_line(DiffLineKind::Deleted, "    let old_val = 1;"),
                    make_line(DiffLineKind::Deleted, "    let untouched_del = 9;"),
                    make_line(DiffLineKind::Added, "    let new_val = 1;"),
                    make_line(DiffLineKind::Context, "}"),
                ],
            }],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        });

        let cache = LazyWordDiffCache::default();
        let lines = &diff1.hunks[0].lines;

        // Unified row for Deleted line 1 pairs with Added line 3.
        let u_del = cache.unified_ranges(&diff1, 0, 1, lines).unwrap();
        assert!(!u_del.is_empty());
        assert_eq!(cache.cached_entry_count(), 2);

        // Unpaired Deleted line 2 returns None.
        assert!(cache.unified_ranges(&diff1, 0, 2, lines).is_none());

        // Subsequent Split query for the same pair hits cache without adding entries.
        let (sl, sr) = cache.split_ranges(&diff1, 0, Some(1), Some(3), lines);
        assert_eq!(sl.as_deref(), Some(&u_del[..]));
        assert!(sr.is_some_and(|r| !r.is_empty()));
        assert_eq!(cache.cached_entry_count(), 2);

        // Different Arc<FileDiff> resets the cache.
        let diff2 = Arc::new((*diff1).clone());
        let _ = cache.unified_ranges(&diff2, 0, 3, &diff2.hunks[0].lines);
        assert_eq!(cache.cached_entry_count(), 2);
    }

    #[test]
    fn highlighted_file_highlights_rust_skips_long_lines_and_cancels() {
        let long = "let a = 1;".repeat(400); // > 2048 bytes
        let content = format!("fn demo() {{\n{long}\n    let x = 42;\n");
        let hl =
            HighlightedFile::build_cancellable("src/demo.rs", &content, 4, &AtomicBool::new(false))
                .unwrap();
        assert_eq!(hl.lines.len(), 4);
        assert_eq!(hl.lines[0][0].fg, (0xCF, 0x8E, 0x6D)); // `fn`
        assert!(hl.lines[1].is_empty(), "long line must skip syntect");
        assert!(
            !hl.lines[2].is_empty(),
            "normal line after long line highlights"
        );
        assert!(hl.lines[3].is_empty(), "trailing empty line preserved");

        let cancelled = AtomicBool::new(true);
        assert!(
            HighlightedFile::build_cancellable("src/demo.rs", &content, 4, &cancelled).is_none()
        );
    }

    #[test]
    fn word_wrap_partial_grapheme_search_preserves_terminal_cells() {
        use ratatui::{
            buffer::Buffer,
            layout::Rect,
            text::Line,
            widgets::{Paragraph, Widget},
        };
        for hit in [(0, 4), (7, 11)] {
            let mut opts = DiffLineRenderOptions::plain(3, 4, Style::default(), Color::Red, true);
            opts.active_search_range = Some(hit);
            opts.active_search_style = Style::default().bg(Color::Blue);
            let rows = wrap_diff_line_spans_opts("👩‍💻x", &[], &[], opts);
            assert_eq!(rows.len(), 1);
            let area = Rect::new(0, 0, 3, 1);
            let mut buf = Buffer::empty(area);
            Paragraph::new(Line::from(rows[0].clone())).render(area, &mut buf);
            assert_eq!(buf[(0, 0)].symbol(), "👩‍💻");
            assert_eq!(buf[(0, 0)].bg, Color::Blue);
            assert_eq!(buf[(2, 0)].symbol(), "x");
        }
    }

    #[test]
    fn word_wrap_diff_boundary_space_hit_remains_visible() {
        for text in ["hello world", "hello  world"] {
            let mut opts = DiffLineRenderOptions::plain(5, 4, Style::default(), Color::Red, true);
            opts.search_ranges = &[(5, 6)];
            opts.search_style = Style::default().bg(Color::Blue);
            let rows = wrap_diff_line_spans_opts(text, &[], &[], opts);
            assert_eq!(rows.len(), 2);
            assert_eq!(wrapped_line_row_count(text, 5, 4), 2);
            assert_eq!(rows[1][0].content, "w");
            assert_eq!(rows[1][0].style.bg, Some(Color::Blue));
            assert!(rows[1][0].style.add_modifier.contains(Modifier::UNDERLINED));
        }
    }

    #[test]
    fn word_wrap_syntax_token_across_collapsed_space_does_not_underline_or_bleed() {
        let comment = SyntaxToken {
            start: 0,
            end: 10,
            fg: (128, 128, 128),
            bold: false,
            italic: true,
            underline: false,
        };
        let opts = DiffLineRenderOptions::plain(6, 4, Style::default(), Color::Red, true);
        let rows = wrap_diff_line_spans_opts("// fix bug", &[comment], &[], opts);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1][0].content, "bug");
        assert_eq!(rows[1][0].style.fg, Some(Color::Rgb(128, 128, 128)));
        assert!(!rows[1][0].style.add_modifier.contains(Modifier::UNDERLINED));

        // Word-diff highlight on the collapsed space carries word_bg + underline
        // without clobbering the next row's own syntax token color.
        let tokens = [
            SyntaxToken {
                start: 0,
                end: 6,
                fg: (0, 200, 0),
                bold: false,
                italic: false,
                underline: false,
            },
            SyntaxToken {
                start: 6,
                end: 11,
                fg: (200, 200, 0),
                bold: false,
                italic: false,
                underline: false,
            },
        ];
        let opts = DiffLineRenderOptions::plain(5, 4, Style::default(), Color::Red, true);
        let rows = wrap_diff_line_spans_opts("hello world", &tokens, &[(5, 6)], opts);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1][0].content, "w");
        assert_eq!(rows[1][0].style.fg, Some(Color::Rgb(200, 200, 0)));
        assert_eq!(rows[1][0].style.bg, Some(Color::Red));
        assert!(rows[1][0].style.add_modifier.contains(Modifier::UNDERLINED));

        // Inactive search on the collapsed space must not override active search on the next glyph.
        let mut opts = DiffLineRenderOptions::plain(5, 4, Style::default(), Color::Red, true);
        opts.search_ranges = &[(5, 6)];
        opts.search_style = Style::default().bg(Color::Blue);
        opts.active_search_range = Some((6, 11));
        opts.active_search_style = Style::default().bg(Color::Yellow);
        let rows = wrap_diff_line_spans_opts("hello world", &[], &[], opts);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1][0].content, "w");
        assert_eq!(rows[1][0].style.bg, Some(Color::Yellow));
        assert!(rows[1][0].style.add_modifier.contains(Modifier::UNDERLINED));
    }

    #[test]
    fn word_wrap_preserves_diff_styles_and_measured_height() {
        let text = "a\thello world";
        let mut opts = DiffLineRenderOptions::plain(8, 4, Style::default(), Color::Red, true);
        opts.search_ranges = &[(8, 13)];
        opts.search_style = Style::default().bg(Color::Blue);
        let rows = wrap_diff_line_spans_opts(text, &[], &[(2, 7)], opts);
        assert_eq!(rows.len(), wrapped_line_row_count(text, 8, 4));
        let lines: Vec<String> = rows
            .iter()
            .map(|row| row.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(lines, ["a   ", "hello ", "world"]);
        assert_eq!(rows[1][0].style.bg, Some(Color::Red));
        assert_eq!(rows[2][0].style.bg, Some(Color::Blue));
    }

    #[test]
    fn tab_stop_alignment_and_cjk_horizontal_slice_and_soft_wrap() {
        let base = Style::default().bg(Color::Rgb(30, 30, 30));
        let word_bg = Color::Rgb(60, 90, 60);
        let search_style = Style::default().bg(Color::Rgb(120, 100, 30));
        let active_search_style = Style::default().bg(Color::Rgb(200, 150, 30));
        let make_opts =
            |max_width, horiz_scroll, search_ranges, active_search_range| DiffLineRenderOptions {
                max_width,
                tab_size: 4,
                horiz_scroll,
                base,
                word_bg,
                search_ranges,
                active_search_range,
                search_style,
                active_search_style,
                true_color: true,
            };

        // True tab-stop alignment:
        // "a\tx": 'a' at col 0..1 -> tab expands to 3 spaces (col 1..4) -> 'x' at col 4
        let s1: String = render_diff_line_spans_opts("a\tx", &[], &[], make_opts(20, 0, &[], None))
            .into_iter()
            .map(|s| s.content.into_owned())
            .collect();
        assert_eq!(s1, "a   x");

        // "中\tx": '中' at col 0..2 -> tab expands to 2 spaces (col 2..4) -> 'x' at col 4
        let s2: String =
            render_diff_line_spans_opts("中\tx", &[], &[], make_opts(20, 0, &[], None))
                .into_iter()
                .map(|s| s.content.into_owned())
                .collect();
        assert_eq!(s2, "中  x");
        assert_eq!(line_display_width("中\tx", 4), 5);

        // CJK horizontal slice landing on column 1 (middle of '中' occupying cols 0..2)
        // emits 1 space placeholder so subsequent columns stay aligned without jitter.
        let s3: String =
            render_diff_line_spans_opts("中文字abc", &[], &[], make_opts(20, 1, &[], None))
                .into_iter()
                .map(|s| s.content.into_owned())
                .collect();
        assert_eq!(s3, " 文字abc");

        // CJK-safe soft wrap: width 5 wraps "中文字abc" (2+2+2+1+1+1 = 9 cols) into:
        // row 0: "中文" (4 cols, next '字' is 2 cols -> doesn't fit in remaining 1 col)
        // row 1: "字abc" (2+3 = 5 cols)
        assert_eq!(wrapped_line_row_count("中文字abc", 5, 4), 2);
        let wrapped = wrap_diff_line_spans_opts("中文字abc", &[], &[], make_opts(5, 0, &[], None));
        let wrapped_lines: Vec<String> = wrapped
            .into_iter()
            .map(|row| row.into_iter().map(|s| s.content.into_owned()).collect())
            .collect();
        assert_eq!(wrapped_lines, vec!["中文", "字abc"]);

        // Search match highlight overrides base and distinguishes active match.
        let spans = render_diff_line_spans_opts(
            "foo bar foo",
            &[],
            &[],
            make_opts(40, 0, &[(0, 3), (8, 11)], Some((8, 11))),
        );
        let first_foo = spans.iter().find(|s| s.content == "foo").unwrap();
        let active_foo = spans.iter().rev().find(|s| s.content == "foo").unwrap();
        assert_eq!(first_foo.style.bg, search_style.bg);
        assert_eq!(active_foo.style.bg, active_search_style.bg);
    }

    #[test]
    fn two_face_extended_languages_resolve_and_tokenize() {
        let ss = syntax_set();
        let cases: &[(&str, &str)] = &[
            (
                "src/App.tsx",
                "import React from 'react';\ninterface Props { id: number }\nexport const Btn = <T,>({ id }: Props) => <Button onClick={() => id}>ok</Button>;\n",
            ),
            (
                "src/mod.ts",
                "export interface User { name: string }\nconst x: number = 42;\n",
            ),
            ("src/mod.mts", "export const v: string = 'mts';\n"),
            ("src/mod.cts", "export const v: number = 1;\n"),
            (
                "types/index.d.ts",
                "export declare function greet(name: string): void;\n",
            ),
            (
                "src/App.jsx",
                "export const App = () => <div className=\"hi\">hello</div>;\n",
            ),
            ("src/index.js", "const fn = (a) => a + 1;\n"),
            ("src/index.mjs", "export const x = 123;\n"),
            ("src/index.cjs", "module.exports = { ok: true };\n"),
            (
                "Cargo.toml",
                "[package]\nname = \"jbgit\"\nversion = \"0.2.3\"\n",
            ),
            (
                "src/App.vue",
                "<template><div class=\"a\">hi</div></template>\n<script setup lang=\"ts\">const x = 1;</script>\n",
            ),
            (
                "src/App.svelte",
                "<script>let count = 0;</script>\n<button>{count}</button>\n",
            ),
            ("src/Main.kt", "fun main() { val x: Int = 1 }\n"),
            ("build.gradle.kts", "plugins { kotlin(\"jvm\") }\n"),
            ("Sources/App.swift", "struct User { let id: Int }\n"),
            (
                "styles/app.scss",
                "$primary: #3574f0;\n.btn { color: $primary; }\n",
            ),
            (
                "styles/app.less",
                "@primary: #3574f0;\n.btn { color: @primary; }\n",
            ),
            ("Dockerfile", "FROM rust:1.85\nRUN cargo build --release\n"),
            (
                "scripts/build.ps1",
                "param([string]$Name = \"world\")\nWrite-Host $Name\n",
            ),
            (
                "infra/main.tf",
                "resource \"aws_s3_bucket\" \"b\" {\n  bucket = \"demo\"\n}\n",
            ),
            (
                "src/main.zig",
                "const std = @import(\"std\");\npub fn main() void {}\n",
            ),
            (
                "flake.nix",
                "{ inputs, ... }: let x = 1; in { inherit x; }\n",
            ),
            (
                "api/schema.proto",
                "syntax = \"proto3\";\nmessage User { string name = 1; }\n",
            ),
            (
                "CMakeLists.txt",
                "cmake_minimum_required(VERSION 3.20)\nproject(demo)\n",
            ),
            ("schema.graphql", "type Query { user(id: ID!): String }\n"),
            ("config.ini", "[core]\nautocrlf = false\n"),
            (
                "tsconfig.jsonc",
                "// comment\n{ \"compilerOptions\": { \"strict\": true } }\n",
            ),
            ("src/main.dart", "void main() { final x = 'hi'; }\n"),
            (
                "lib/app.ex",
                "defmodule App do\n  def hi, do: \"ok\"\nend\n",
            ),
            (
                "src/Program.cs",
                "public class App { static void Main() {} }\n",
            ),
            ("web/index.php", "<?php function hi() { return 'ok'; }\n"),
            (
                "db/query.sql",
                "SELECT id, name FROM users WHERE active = true;\n",
            ),
            (
                "scripts/run.zsh",
                "if [[ -n \"$HOME\" ]]; then echo \"ok\"; fi\n",
            ),
            ("README.mdx", "# Title\n\n`code` and **bold**\n"),
            (".gitignore", "# ignore\ntarget/\n*.log\n"),
            (".editorconfig", "[*]\nindent_style = space\n"),
        ];

        let mut failures = Vec::new();
        for &(path, sample) in cases {
            let (_, syn) = resolve_syntax(path, None);
            if syn.name == "Plain Text" {
                failures.push(format!("{path}: Plain Text"));
                continue;
            }
            let hl = HighlightedFile::build_cancellable(
                path,
                sample,
                sample.lines().count(),
                &AtomicBool::new(false),
            )
            .expect("highlight file");
            let distinct_colors: std::collections::BTreeSet<(u8, u8, u8)> = hl
                .lines
                .iter()
                .flat_map(|line| line.iter().map(|t| t.fg))
                .collect();
            if distinct_colors.len() < 2 {
                failures.push(format!(
                    "{path} ({}): only {} colors: {distinct_colors:?}",
                    syn.name,
                    distinct_colors.len()
                ));
            }
        }
        if !failures.is_empty() {
            let js_syns: Vec<_> = ss
                .syntaxes()
                .iter()
                .filter(|s| {
                    let n = s.name.to_ascii_lowercase();
                    n.contains("script")
                        || n.contains("jsx")
                        || n.contains("react")
                        || n.contains("babel")
                        || n.contains("vue")
                        || n.contains("svelte")
                })
                .map(|s| format!("{} ({:?})", s.name, s.file_extensions))
                .collect();
            panic!(
                "syntax coverage failures:\n  {}\nrelevant syntaxes:\n  {}",
                failures.join("\n  "),
                js_syns.join("\n  ")
            );
        }
    }

    #[test]
    fn find_syntax_handles_paths_dotfiles_patterns_and_shebangs() {
        let ss = syntax_set();
        let path_cases = [
            "sub/Makefile",
            "nested/dir/Gemfile",
            "nested/dir/Rakefile",
            "nested/dir/SConstruct",
            "nested\\win\\path\\app.tsx",
            "deploy/Dockerfile.prod",
            "deploy/Containerfile.ci",
            "deploy/Containerfile-prod",
            "build/Makefile.linux",
            ".bashrc",
            ".profile",
            ".env.local",
            "Cargo.lock",
            "Justfile",
            "views/page.html.erb",
        ];
        for path in path_cases {
            let syn = find_syntax(ss, path, None);
            assert_ne!(
                syn.name, "Plain Text",
                "expected non-Plain-Text syntax for path `{path}`"
            );
        }

        // Shebang detection via find_syntax, HighlightedFile, and HighlightedDiff
        let bash_syn = find_syntax(ss, "scripts/deploy", Some("#!/usr/bin/env bash"));
        assert!(
            bash_syn.name.to_ascii_lowercase().contains("bash")
                || bash_syn.name.to_ascii_lowercase().contains("shell"),
            "unexpected bash shebang syntax: {}",
            bash_syn.name
        );
        let py_syn = find_syntax(ss, "scripts/deploy", Some("#!/usr/bin/env python3"));
        assert!(
            py_syn.name.to_ascii_lowercase().contains("python"),
            "unexpected python shebang syntax: {}",
            py_syn.name
        );
        let node_syn = find_syntax(ss, "scripts/run", Some("#!/usr/bin/env node"));
        assert!(
            node_syn.name.to_ascii_lowercase().contains("javascript"),
            "unexpected node shebang syntax: {}",
            node_syn.name
        );
        let (_, pwsh_syn) = resolve_syntax("scripts/run", Some("#!/usr/bin/env pwsh"));
        assert!(
            pwsh_syn.name.to_ascii_lowercase().contains("powershell"),
            "unexpected pwsh shebang syntax: {}",
            pwsh_syn.name
        );
        // `.ps1` extension must take precedence over an unrelated shebang,
        // while a dot-only `.ps1` filename stays Plain Text.
        let (_, ps1_over_shebang) =
            resolve_syntax("scripts/deploy.ps1", Some("#!/usr/bin/env bash"));
        assert!(
            ps1_over_shebang
                .name
                .to_ascii_lowercase()
                .contains("powershell"),
            "`.ps1` extension must win over bash shebang: {}",
            ps1_over_shebang.name
        );
        let (_, dot_ps1) = resolve_syntax(".ps1", None);
        assert_eq!(dot_ps1.name, "Plain Text");

        // HighlightedFile picks up shebang for extensionless script
        let py_script = "#!/usr/bin/env python3\ndef greet(name):\n    return \"hello\"\n";
        let hl_file = HighlightedFile::build_cancellable(
            "scripts/deploy",
            py_script,
            3,
            &AtomicBool::new(false),
        )
        .unwrap();
        let def_tok = hl_file.lines[1].iter().find(|t| t.start == 0).unwrap();
        assert_eq!(def_tok.fg, (0xCF, 0x8E, 0x6D), "Python `def` keyword color");

        // HighlightedDiff picks up shebang from line 1
        let diff = FileDiff {
            key: FileDiffKey {
                details: DetailsKey::single(Oid::ZERO),
                path: "scripts/deploy".into(),
                old_path: None,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            hunks: vec![DiffHunk {
                header: "@@ -0,0 +1,3 @@".into(),
                lines: vec![
                    DiffLine {
                        kind: DiffLineKind::Added,
                        old_lineno: None,
                        new_lineno: Some(1),
                        text: "#!/usr/bin/env bash".into(),
                        word_ranges: Vec::new(),
                    },
                    DiffLine {
                        kind: DiffLineKind::Added,
                        old_lineno: None,
                        new_lineno: Some(2),
                        text: "if [ -n \"$HOME\" ]; then echo \"ok\"; fi".into(),
                        word_ranges: Vec::new(),
                    },
                ],
            }],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        };
        let hl_diff = HighlightedDiff::build(&diff);
        let if_tok = hl_diff.hunks[0][1].iter().find(|t| t.start == 0).unwrap();
        assert_eq!(if_tok.fg, (0xCF, 0x8E, 0x6D), "Bash `if` keyword color");

        // HighlightedDiff falls back to old_lineno == 1 shebang when new_lineno == 1 is empty
        // and strips trailing CR from CRLF shebangs.
        let fallback_diff = FileDiff {
            key: diff.key.clone(),
            hunks: vec![DiffHunk {
                header: "@@ -1,2 +1,2 @@".into(),
                lines: vec![
                    DiffLine {
                        kind: DiffLineKind::Deleted,
                        old_lineno: Some(1),
                        new_lineno: None,
                        text: "#!/usr/bin/env bash\r".into(),
                        word_ranges: Vec::new(),
                    },
                    DiffLine {
                        kind: DiffLineKind::Added,
                        old_lineno: None,
                        new_lineno: Some(1),
                        text: String::new(),
                        word_ranges: Vec::new(),
                    },
                    DiffLine {
                        kind: DiffLineKind::Context,
                        old_lineno: Some(2),
                        new_lineno: Some(2),
                        text: "if [ -n \"$HOME\" ]; then echo \"ok\"; fi".into(),
                        word_ranges: Vec::new(),
                    },
                ],
            }],
            ..diff
        };
        let hl_fallback = HighlightedDiff::build(&fallback_diff);
        let if_fallback = hl_fallback.hunks[0][2]
            .iter()
            .find(|t| t.start == 0)
            .unwrap();
        assert_eq!(
            if_fallback.fg,
            (0xCF, 0x8E, 0x6D),
            "empty new line 1 must fall back to old line 1 CRLF shebang"
        );
    }

    #[test]
    fn minified_tsx_line_skips_tokenization_and_cancels_cleanly() {
        let minified = "export const X = () => <div className=\"a\">x</div>;".repeat(500); // > 20 KB
        assert!(minified.len() > 20 * 1024);
        let diff = FileDiff {
            key: FileDiffKey {
                details: DetailsKey::single(Oid::ZERO),
                path: "web/bundle.tsx".into(),
                old_path: None,
                context: DiffContext::Three,
                whitespace: jbgit_core::WhitespaceMode::Default,
            },
            hunks: vec![DiffHunk {
                header: "@@ -1,2 +1,2 @@".into(),
                lines: vec![
                    DiffLine {
                        kind: DiffLineKind::Added,
                        old_lineno: None,
                        new_lineno: Some(1),
                        text: minified,
                        word_ranges: Vec::new(),
                    },
                    DiffLine {
                        kind: DiffLineKind::Added,
                        old_lineno: None,
                        new_lineno: Some(2),
                        text: "export const ok = true;".into(),
                        word_ranges: Vec::new(),
                    },
                ],
            }],
            is_binary: false,
            binary: None,
            is_truncated: false,
            is_too_large: false,
            lfs: None,
            mode_change: None,
        };
        let hl = HighlightedDiff::build_cancellable_file(&diff, &AtomicBool::new(false)).unwrap();
        assert!(hl.hunks[0][0].is_empty(), "20KB tsx line must skip syntect");
        assert!(!hl.hunks[0][1].is_empty(), "normal tsx line must highlight");

        let cancelled = AtomicBool::new(true);
        assert!(HighlightedDiff::build_cancellable_file(&diff, &cancelled).is_none());
    }

    fn token_for_substr<'a>(
        line: &str,
        tokens: &'a [SyntaxToken],
        needle: &str,
    ) -> &'a SyntaxToken {
        let start = line
            .find(needle)
            .unwrap_or_else(|| panic!("substring `{needle}` not found in `{line}`"));
        tokens
            .iter()
            .find(|t| t.start <= start && start < t.end)
            .unwrap_or_else(|| {
                panic!("no syntax token covering `{needle}` (byte {start}) in `{line}`: {tokens:?}")
            })
    }

    #[test]
    fn expanded_textmate_scopes_color_tsx_toml_json_and_markdown() {
        let darcula = crate::theme::ThemePalette::darcula(true).syntax;

        // 1. TSX: keywords, types, JSX HTML tag, JSX attribute, string
        let tsx = "interface Props { label: string }\nexport const Btn = ({ label }: Props) => <button className=\"primary\">{label}</button>;\n";
        let hl_tsx = HighlightedFile::build_cancellable_with_palette(
            "src/Btn.tsx",
            tsx,
            2,
            &darcula,
            &AtomicBool::new(false),
        )
        .unwrap();
        let line0 = "interface Props { label: string }";
        let line1 = "export const Btn = ({ label }: Props) => <button className=\"primary\">{label}</button>;";
        assert_eq!(
            token_for_substr(line0, &hl_tsx.lines[0], "interface").fg,
            darcula.keyword
        );
        assert_eq!(
            token_for_substr(line0, &hl_tsx.lines[0], "Props").fg,
            darcula.type_name
        );
        assert_eq!(
            token_for_substr(line0, &hl_tsx.lines[0], "string").fg,
            darcula.type_name
        );
        assert_eq!(
            token_for_substr(line1, &hl_tsx.lines[1], "export").fg,
            darcula.keyword
        );
        assert_eq!(
            token_for_substr(line1, &hl_tsx.lines[1], "const").fg,
            darcula.keyword
        );
        assert_eq!(
            token_for_substr(line1, &hl_tsx.lines[1], "button").fg,
            darcula.tag,
            "JSX HTML tag `button` must use tag color, not plain foreground"
        );
        assert_eq!(
            token_for_substr(line1, &hl_tsx.lines[1], "className").fg,
            darcula.attribute,
            "JSX prop `className` must use attribute color, not plain foreground"
        );
        assert_eq!(
            token_for_substr(line1, &hl_tsx.lines[1], "primary").fg,
            darcula.string
        );

        // 2. Cargo.toml: section header & key vs string value
        let toml_src = "[package]\nname = \"jbgit\"\n";
        let hl_toml = HighlightedFile::build_cancellable_with_palette(
            "Cargo.toml",
            toml_src,
            2,
            &darcula,
            &AtomicBool::new(false),
        )
        .unwrap();
        let pkg_fg = token_for_substr("[package]", &hl_toml.lines[0], "package").fg;
        let key_fg = token_for_substr("name = \"jbgit\"", &hl_toml.lines[1], "name").fg;
        let val_fg = token_for_substr("name = \"jbgit\"", &hl_toml.lines[1], "jbgit").fg;
        assert_eq!(
            pkg_fg, darcula.property,
            "TOML section `[package]` should use property color"
        );
        assert_eq!(
            key_fg, darcula.property,
            "TOML key `name` should use property color"
        );
        assert_ne!(
            key_fg, val_fg,
            "TOML key and string value must have distinct colors"
        );
        assert_eq!(val_fg, darcula.string);

        // 3. package.json: key vs string value
        let json_src = "{\n  \"dependencies\": {\n    \"react\": \"^19.0.0\"\n  }\n}\n";
        let hl_json = HighlightedFile::build_cancellable_with_palette(
            "package.json",
            json_src,
            5,
            &darcula,
            &AtomicBool::new(false),
        )
        .unwrap();
        let dep_key_fg =
            token_for_substr("  \"dependencies\": {", &hl_json.lines[1], "dependencies").fg;
        let react_key_fg =
            token_for_substr("    \"react\": \"^19.0.0\"", &hl_json.lines[2], "react").fg;
        let react_val_fg =
            token_for_substr("    \"react\": \"^19.0.0\"", &hl_json.lines[2], "^19.0.0").fg;
        assert_eq!(
            dep_key_fg, darcula.property,
            "JSON key should use property color"
        );
        assert_eq!(
            react_key_fg, darcula.property,
            "JSON key should use property color"
        );
        assert_eq!(
            react_val_fg, darcula.string,
            "JSON value should use string color"
        );
        assert_ne!(react_key_fg, react_val_fg);

        // 4. Markdown: heading (bold), inline code, link
        let md_src = "# Heading\nUse `code` and [link](https://example.com)\n";
        let hl_md = HighlightedFile::build_cancellable_with_palette(
            "README.md",
            md_src,
            2,
            &darcula,
            &AtomicBool::new(false),
        )
        .unwrap();
        let heading_tok = token_for_substr("# Heading", &hl_md.lines[0], "Heading");
        assert_eq!(heading_tok.fg, darcula.markup_heading);
        assert!(heading_tok.bold, "Markdown heading should be bold");
        let md_line1 = "Use `code` and [link](https://example.com)";
        let code_tok = token_for_substr(md_line1, &hl_md.lines[1], "code");
        assert_eq!(code_tok.fg, darcula.string);
        let url_tok = token_for_substr(md_line1, &hl_md.lines[1], "https://example.com");
        assert_eq!(url_tok.fg, darcula.markup_link);
        assert!(url_tok.underline, "Markdown link URL should be underlined");
        let md_spans = render_diff_line_spans(
            md_line1,
            &hl_md.lines[1],
            &[],
            80,
            Style::default(),
            Color::Reset,
            true,
        );
        let url_span = md_spans
            .iter()
            .find(|s| s.content.contains("https://example.com"))
            .expect("rendered markdown link span");
        assert!(
            url_span.style.add_modifier.contains(Modifier::UNDERLINED),
            "rendered markdown link span must carry Modifier::UNDERLINED"
        );
    }

    #[test]
    fn syntax_highlighting_follows_theme_flavors_and_partial_overrides() {
        use crate::config::{SyntaxSection, ThemeConfig, ThemeConfigOverlay, ThemeFlavor};
        use crate::theme::ThemePalette;

        let flavors = [
            ThemeFlavor::Darcula,
            ThemeFlavor::CatppuccinMocha,
            ThemeFlavor::GruvboxDark,
        ];
        let rust_code = "fn demo() -> &'static str { \"ok\" }\n";
        let tsx_code = "export const X = () => <button className=\"a\">ok</button>;\n";

        let mut rust_kw_colors = Vec::new();
        let mut tsx_tag_colors = Vec::new();

        for flavor in flavors {
            let palette = ThemePalette::from_builtin_flavor(&flavor, true);
            let hl_rs = HighlightedFile::build_cancellable_with_palette(
                "src/lib.rs",
                rust_code,
                1,
                &palette.syntax,
                &AtomicBool::new(false),
            )
            .unwrap();
            let fn_fg = token_for_substr(rust_code, &hl_rs.lines[0], "fn").fg;
            assert_eq!(fn_fg, palette.syntax.keyword, "rust keyword for {flavor:?}");
            rust_kw_colors.push(fn_fg);

            let hl_tsx = HighlightedFile::build_cancellable_with_palette(
                "src/X.tsx",
                tsx_code,
                1,
                &palette.syntax,
                &AtomicBool::new(false),
            )
            .unwrap();
            let tag_fg = token_for_substr(tsx_code, &hl_tsx.lines[0], "button").fg;
            assert_eq!(tag_fg, palette.syntax.tag, "tsx tag for {flavor:?}");
            tsx_tag_colors.push(tag_fg);

            // `highlight_single_line` must also follow the active palette without serving stale cache.
            let single = highlight_single_line("src/lib.rs", "fn demo() {}", &palette.syntax);
            assert_eq!(
                single[0].fg, palette.syntax.keyword,
                "single-line cache must key on palette for {flavor:?}"
            );
        }

        // All three flavors must yield distinct keyword and tag colors.
        let unique_kw: std::collections::BTreeSet<_> = rust_kw_colors.into_iter().collect();
        let unique_tag: std::collections::BTreeSet<_> = tsx_tag_colors.into_iter().collect();
        assert_eq!(unique_kw.len(), 3);
        assert_eq!(unique_tag.len(), 3);

        // Legacy theme.toml without `[syntax]` parses cleanly and inherits flavor defaults.
        let legacy_toml = r##"
flavor = "catppuccin-mocha"

[palette]
bg_canvas = "#11111B"
"##;
        let legacy_ov: ThemeConfigOverlay = toml::from_str(legacy_toml).expect("legacy theme.toml");
        let mut legacy_cfg = ThemeConfig::default();
        legacy_cfg.merge_overlay(&legacy_ov);
        let legacy_pal = ThemePalette::from_config_with_truecolor(&legacy_cfg, true);
        let mocha_pal = ThemePalette::catppuccin_mocha(true);
        assert_eq!(legacy_pal.syntax.keyword, mocha_pal.syntax.keyword);
        assert_eq!(legacy_pal.syntax.tag, mocha_pal.syntax.tag);
        assert_eq!(legacy_pal.syntax.background, (0x11, 0x11, 0x1B));

        // Partial `[syntax]` override updates only overridden token colors.
        let partial_toml = r##"
flavor = "darcula"

[syntax]
tag = "#FF00AA"
"##;
        let partial_ov: ThemeConfigOverlay =
            toml::from_str(partial_toml).expect("partial syntax override");
        let mut partial_cfg = ThemeConfig::default();
        partial_cfg.merge_overlay(&partial_ov);
        assert_eq!(
            partial_cfg.syntax,
            SyntaxSection {
                tag: Some("#FF00AA".into()),
                ..SyntaxSection::default()
            }
        );
        let partial_pal = ThemePalette::from_config_with_truecolor(&partial_cfg, true);
        let darcula_pal = ThemePalette::darcula(true);
        assert_eq!(partial_pal.syntax.tag, (0xFF, 0x00, 0xAA));
        assert_eq!(partial_pal.syntax.keyword, darcula_pal.syntax.keyword);
        assert_eq!(partial_pal.syntax.attribute, darcula_pal.syntax.attribute);

        let hl_override = HighlightedFile::build_cancellable_with_palette(
            "src/X.tsx",
            tsx_code,
            1,
            &partial_pal.syntax,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            token_for_substr(tsx_code, &hl_override.lines[0], "button").fg,
            (0xFF, 0x00, 0xAA)
        );
        assert_eq!(
            token_for_substr(tsx_code, &hl_override.lines[0], "export").fg,
            darcula_pal.syntax.keyword
        );
    }
}
