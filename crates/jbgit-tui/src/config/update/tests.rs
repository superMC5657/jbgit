use std::fs;

use super::*;
use crate::config::{
    AppConfig, BUILTIN_KEYMAP_DEFAULT_TOML, BUILTIN_KEYMAP_JETBRAINS_TOML, BUILTIN_KEYMAP_VIM_TOML,
    BUILTIN_THEME_DARCULA_TOML, DEFAULT_JBGIT_TOML, JbgitConfig, KeymapConfigOverlay,
    ThemeFlavorData,
};

#[test]
fn test_all_builtin_templates_are_idempotent_against_themselves() {
    for &(name, template) in &BUILTIN_CONFIG_TEMPLATES {
        let outcome =
            merge_toml_template(template, template).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            outcome.added_fields, 0,
            "template {name} should add 0 fields to itself"
        );
        assert_eq!(
            outcome.content, template,
            "template {name} content should be unchanged"
        );
    }
}

#[test]
fn test_merge_old_jbgit_toml_preserves_values_and_comments_and_adds_new_fields() {
    let old_user_toml = r#"# 我的自定义 jbgit 配置头注释
[general]
# 我喜欢英文界面
language = "en-US" # inline comment
flavor = "catppuccin-mocha"

[commit]
warn_crlf = false

[push]
# 只保护 main，我故意删掉了 master
protected_branches = ["main"]

[layout]
log_ratio = [2, 5, 3]
"#;

    let outcome = merge_toml_template(old_user_toml, DEFAULT_JBGIT_TOML).unwrap();
    assert!(outcome.added_fields > 20);

    // User comments and values must be preserved intact.
    assert!(outcome.content.contains("# 我的自定义 jbgit 配置头注释"));
    assert!(outcome.content.contains("# 我喜欢英文界面"));
    assert!(
        outcome
            .content
            .contains("language = \"en-US\" # inline comment")
    );
    assert!(
        outcome
            .content
            .contains("# 只保护 main，我故意删掉了 master")
    );

    // Must NOT duplicate template file header; commented-out optional field `# tree_speed_search = false`
    // should be included under `[keymap]`.
    assert!(!outcome.content.contains("# jbgit 主配置文件"));
    let keymap_idx = outcome.content.find("[keymap]").expect("[keymap] added");
    let graph_idx = outcome.content.find("[graph]").expect("[graph] added");
    assert!(keymap_idx < graph_idx);
    let keymap_section = &outcome.content[keymap_idx..graph_idx];
    assert!(
        keymap_section.contains("# tree_speed_search = false"),
        "[keymap] should include commented-out optional field:\n{keymap_section}"
    );

    // New fields and their comments must be present.
    assert!(outcome.content.contains("default_tab = \"log\""));
    assert!(outcome.content.contains("# 启动时默认打开的工作区标签页"));
    assert!(outcome.content.contains("gpg_sign = \"auto\""));
    assert!(outcome.content.contains("[log]"));
    assert!(outcome.content.contains("diff_dock = \"details\""));
    assert!(outcome.content.contains("[annotate]"));
    assert!(outcome.content.contains("gutter_width = 28"));
    assert!(outcome.content.contains("scrollbar_width = \"normal\""));
    assert!(outcome.content.contains("reflog_right_ratio = [ 7, 13 ]"));

    // Merged file must deserialize cleanly and honor every user override.
    let parsed: JbgitConfig =
        toml::from_str(&outcome.content).expect("merged jbgit.toml must parse as JbgitConfig");
    assert_eq!(parsed.general.language, crate::config::LanguagePref::EnUs);
    assert_eq!(
        parsed.general.flavor,
        crate::config::ThemeFlavor::CatppuccinMocha
    );
    assert!(!parsed.commit.warn_crlf);
    assert_eq!(parsed.push.protected_branches, vec!["main".to_string()]);
    assert_eq!(parsed.layout.log_ratio.weights(), [2, 5, 3]);
    assert_eq!(parsed.layout.reflog_right_ratio.weights(), [7, 13]);

    // Second merge must be an exact no-op.
    let second = merge_toml_template(&outcome.content, DEFAULT_JBGIT_TOML).unwrap();
    assert_eq!(second.added_fields, 0);
    assert_eq!(second.content, outcome.content);
}

#[test]
fn test_merge_old_theme_preserves_custom_colors_tracks_and_merges_inline_refs_and_syntax() {
    let old_theme = r##"# My custom darcula tweaks
[palette]
# Darker canvas
bg_canvas = "#111111"
fg_primary = "#EEEEEE"

[refs]
head = { icon = "#FFFFFF" }

[graph]
tracks = [
    { fg = "#FF0000", muted_bg = "#330000" }, # custom single track
]
"##;

    let outcome = merge_toml_template(old_theme, BUILTIN_THEME_DARCULA_TOML).unwrap();
    assert!(outcome.added_fields > 30);

    // User comments and values preserved.
    assert!(outcome.content.contains("# My custom darcula tweaks"));
    assert!(outcome.content.contains("# Darker canvas"));
    assert!(outcome.content.contains("bg_canvas = \"#111111\""));
    assert!(outcome.content.contains("# custom single track"));
    assert!(!outcome.content.contains("# jbgit 主题预设：Darcula"));

    // New palette keys and [syntax] table added.
    assert!(outcome.content.contains("bg_hover = \"#2D2F34\""));
    assert!(outcome.content.contains("annotate_age_4 = \"#25262A\""));
    assert!(outcome.content.contains("[syntax]"));
    assert!(outcome.content.contains("markup_link = \"#548AF7\""));

    let parsed: ThemeFlavorData =
        toml::from_str(&outcome.content).expect("merged theme must parse as ThemeFlavorData");
    assert_eq!(parsed.palette.bg_canvas.as_deref(), Some("#111111"));
    assert_eq!(parsed.palette.bg_hover.as_deref(), Some("#2D2F34"));
    // Partial inline table keeps user's `icon` and merges missing `pill_bg`/`pill_fg`.
    let head = parsed.refs.head.as_ref().expect("refs.head present");
    assert_eq!(head.icon.as_deref(), Some("#FFFFFF"));
    assert_eq!(head.pill_bg.as_deref(), Some("#3A3728"));
    assert_eq!(head.pill_fg.as_deref(), Some("#F2E49B"));
    // Missing ref styles added.
    assert_eq!(
        parsed.refs.tag.as_ref().and_then(|t| t.icon.as_deref()),
        Some("#999999")
    );
    // Existing `tracks` array untouched.
    let tracks = parsed.graph.tracks.as_ref().expect("graph.tracks present");
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].fg.as_deref(), Some("#FF0000"));
    // New `[syntax]` section populated.
    assert_eq!(parsed.syntax.keyword.as_deref(), Some("#CF8E6D"));

    // Idempotent on second run.
    let second = merge_toml_template(&outcome.content, BUILTIN_THEME_DARCULA_TOML).unwrap();
    assert_eq!(second.added_fields, 0);
    assert_eq!(second.content, outcome.content);
}

#[test]
fn test_merge_old_keymaps_preserves_bindings_and_adds_missing_scopes_and_top_level_keys() {
    let old_default = r#"# My custom default keymap
[global]
key_bindings = [
    # Custom quit key
    { on = [ "Q" ], run = "quit", desc = "Quit" },
]

[log]
key_bindings = [
    { on = [ "j" ], run = "cursor_down", desc = "Down" },
]
"#;

    let outcome = merge_toml_template(old_default, BUILTIN_KEYMAP_DEFAULT_TOML).unwrap();
    assert!(outcome.added_fields >= 27); // 2 top-level keys + 25 missing scopes

    // Must not duplicate the 12-line template header comment.
    assert!(!outcome.content.contains("# jbgit 快捷键预设：default"));
    assert!(outcome.content.contains("# My custom default keymap"));
    assert!(outcome.content.contains("# Custom quit key"));
    // Top-level keys inserted with their field comments before [global].
    assert!(
        outcome
            .content
            .contains("# 分支树面板是否直接打字触发模糊速查")
    );
    assert!(outcome.content.contains("tree_speed_search = false"));
    assert!(outcome.content.contains("# 底部快捷键提示栏最大行数"));
    assert!(outcome.content.contains("footer_max_lines = 1"));
    // Section banner before [notification] preserved.
    assert!(
        outcome
            .content
            .contains("通知条 / 文本输入 / 筛选栏 / 模态弹窗与对话框")
    );
    assert!(outcome.content.contains("[notification]"));
    assert!(outcome.content.contains("[conflict]"));
    assert!(outcome.content.contains("[menu]"));

    let parsed: KeymapConfigOverlay = toml::from_str(&outcome.content)
        .expect("merged keymaps/default.toml must parse as KeymapConfigOverlay");
    assert_eq!(parsed.tree_speed_search, Some(false));
    assert_eq!(parsed.footer_max_lines, Some(1));
    let global_bindings = parsed.global.unwrap().key_bindings;
    assert_eq!(global_bindings.len(), 1);
    assert_eq!(global_bindings[0].on, vec!["Q".to_string()]);
    assert!(!parsed.conflict.unwrap().key_bindings.is_empty());
    assert!(!parsed.menu.unwrap().key_bindings.is_empty());

    // Idempotent on second run.
    let second = merge_toml_template(&outcome.content, BUILTIN_KEYMAP_DEFAULT_TOML).unwrap();
    assert_eq!(second.added_fields, 0);
    assert_eq!(second.content, outcome.content);

    // Old vim.toml with only [diff].prepend_keymap gets [diff].append_keymap + comment and top-level key.
    let old_vim = r#"[diff]
prepend_keymap = [
    { on = [ "s" ], run = "stage_selection" },
]
"#;
    let vim_out = merge_toml_template(old_vim, BUILTIN_KEYMAP_VIM_TOML).unwrap();
    assert!(!vim_out.content.contains("# jbgit 快捷键预设：vim"));
    assert!(vim_out.content.contains("tree_speed_search = false"));
    assert!(
        vim_out
            .content
            .contains("# ── 兼容层：保留 default 底表三层重设计")
    );
    assert!(vim_out.content.contains("append_keymap = ["));
    let parsed_vim: KeymapConfigOverlay = toml::from_str(&vim_out.content).unwrap();
    assert_eq!(parsed_vim.diff.as_ref().unwrap().prepend_keymap.len(), 1);
    assert!(!parsed_vim.diff.as_ref().unwrap().append_keymap.is_empty());
    assert_eq!(
        merge_toml_template(&vim_out.content, BUILTIN_KEYMAP_VIM_TOML)
            .unwrap()
            .added_fields,
        0
    );

    // Old jetbrains.toml with [log] prepend_keymap gets append_keymap and tree_speed_search.
    let old_jb = r#"[log]
prepend_keymap = [
    { on = [ "<C-l>" ], run = "focus_filter" },
]
"#;
    let jb_out = merge_toml_template(old_jb, BUILTIN_KEYMAP_JETBRAINS_TOML).unwrap();
    assert!(!jb_out.content.contains("# jbgit 快捷键预设：jetbrains"));
    assert!(jb_out.content.contains("# 分支树面板开启直接打字模糊速查"));
    assert!(jb_out.content.contains("tree_speed_search = true"));
    let parsed_jb: KeymapConfigOverlay = toml::from_str(&jb_out.content).unwrap();
    assert_eq!(parsed_jb.tree_speed_search, Some(true));
    assert!(!parsed_jb.log.unwrap().append_keymap.is_empty());
    assert_eq!(
        merge_toml_template(&jb_out.content, BUILTIN_KEYMAP_JETBRAINS_TOML)
            .unwrap()
            .added_fields,
        0
    );
}

#[test]
fn test_merge_edge_cases_no_trailing_newline_crlf_empty_inline_dotted_and_mismatch() {
    // 1. No trailing newline at EOF
    let no_nl = "[general]\nlanguage = \"en-US\"";
    let out = merge_toml_template(no_nl, DEFAULT_JBGIT_TOML).unwrap();
    let parsed: JbgitConfig = toml::from_str(&out.content).unwrap();
    assert_eq!(parsed.general.language, crate::config::LanguagePref::EnUs);
    assert_eq!(parsed.general.default_tab, crate::config::DefaultTab::Log);

    // 2. CRLF preservation
    let crlf = "[general]\r\nlanguage = \"en-US\"\r\n";
    let out_crlf = merge_toml_template(crlf, DEFAULT_JBGIT_TOML).unwrap();
    assert!(out_crlf.content.contains("\r\n"));
    let without_crlf = out_crlf.content.replace("\r\n", "");
    assert!(
        !without_crlf.contains('\n'),
        "CRLF file should not gain bare LF line endings"
    );
    assert_eq!(
        merge_toml_template(&out_crlf.content, DEFAULT_JBGIT_TOML)
            .unwrap()
            .added_fields,
        0
    );

    // 3. Empty file and comment-only file
    let empty_out = merge_toml_template("", DEFAULT_JBGIT_TOML).unwrap();
    assert!(empty_out.added_fields > 0);
    assert!(toml::from_str::<JbgitConfig>(&empty_out.content).is_ok());
    assert_eq!(
        merge_toml_template(&empty_out.content, DEFAULT_JBGIT_TOML)
            .unwrap()
            .added_fields,
        0
    );

    let comment_only = "# User header only\n";
    let comment_out = merge_toml_template(comment_only, DEFAULT_JBGIT_TOML).unwrap();
    assert!(comment_out.content.contains("# User header only"));
    assert!(toml::from_str::<JbgitConfig>(&comment_out.content).is_ok());
    assert_eq!(
        merge_toml_template(&comment_out.content, DEFAULT_JBGIT_TOML)
            .unwrap()
            .added_fields,
        0
    );

    // 4. Dotted table, implicit parent table, and inline table matching a template standard table
    let exotic = r#"general.language = "en-US"
commit = { warn_crlf = false }
"#;
    let exotic_out = merge_toml_template(exotic, DEFAULT_JBGIT_TOML).unwrap();
    let parsed_exotic: JbgitConfig =
        toml::from_str(&exotic_out.content).expect("merged exotic TOML must parse");
    assert_eq!(
        parsed_exotic.general.language,
        crate::config::LanguagePref::EnUs
    );
    assert_eq!(
        parsed_exotic.general.default_tab,
        crate::config::DefaultTab::Log
    );
    assert!(!parsed_exotic.commit.warn_crlf);
    assert!(parsed_exotic.commit.run_hooks);
    assert_eq!(
        merge_toml_template(&exotic_out.content, DEFAULT_JBGIT_TOML)
            .unwrap()
            .added_fields,
        0
    );

    // 5. Standard table matching a template inline table ([refs.head] in theme)
    let std_refs = "[refs.head]\nicon = \"#123456\"\n";
    let std_refs_out = merge_toml_template(std_refs, BUILTIN_THEME_DARCULA_TOML).unwrap();
    let parsed_refs: ThemeFlavorData = toml::from_str(&std_refs_out.content).unwrap();
    let std_head = parsed_refs.refs.head.as_ref().expect("refs.head present");
    assert_eq!(std_head.icon.as_deref(), Some("#123456"));
    assert_eq!(std_head.pill_bg.as_deref(), Some("#3A3728"));
    assert_eq!(
        merge_toml_template(&std_refs_out.content, BUILTIN_THEME_DARCULA_TOML)
            .unwrap()
            .added_fields,
        0
    );

    // 6. Type mismatch is preserved untouched rather than overwritten
    let mismatch = "log = \"unexpected-scalar\"\n";
    let mismatch_out = merge_toml_template(mismatch, DEFAULT_JBGIT_TOML).unwrap();
    assert!(mismatch_out.content.contains("log = \"unexpected-scalar\""));
    assert_eq!(
        merge_toml_template(&mismatch_out.content, DEFAULT_JBGIT_TOML)
            .unwrap()
            .added_fields,
        0
    );

    // 7. Trailing EOF comment without newline is preserved and doesn't fuse with added tables
    let eof_comment = "[general]\nlanguage = \"en-US\"\n# eof note without newline";
    let eof_out = merge_toml_template(eof_comment, DEFAULT_JBGIT_TOML).unwrap();
    assert!(eof_out.content.contains("# eof note without newline"));
    assert!(toml::from_str::<JbgitConfig>(&eof_out.content).is_ok());
    assert_eq!(
        merge_toml_template(&eof_out.content, DEFAULT_JBGIT_TOML)
            .unwrap()
            .added_fields,
        0
    );
}

#[test]
fn test_update_config_in_dir_backup_idempotency_and_custom_files() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::create_dir_all(dir.join("themes")).unwrap();
    fs::create_dir_all(dir.join("keymaps")).unwrap();

    let orig_jbgit = "[general]\nlanguage = \"en-US\"\n";
    let orig_darcula = "[palette]\nbg_canvas = \"#000000\"\n";
    let orig_custom_theme = "[palette]\nbg_canvas = \"#ABCDEF\"\n";
    fs::write(dir.join("jbgit.toml"), orig_jbgit).unwrap();
    fs::write(dir.join("themes/darcula.toml"), orig_darcula).unwrap();
    fs::write(dir.join("themes/my-custom.toml"), orig_custom_theme).unwrap();

    // First run updates existing built-in files and creates .bak backups.
    let report1 = AppConfig::update_config_detailed(Some(dir));
    assert!(!report1.has_errors());
    assert_eq!(report1.updated_count(), 2);
    assert_eq!(report1.up_to_date_count(), 0);
    assert_eq!(report1.missing_count(), 5);

    assert_eq!(
        fs::read_to_string(dir.join("jbgit.toml.bak")).unwrap(),
        orig_jbgit
    );
    assert_eq!(
        fs::read_to_string(dir.join("themes/darcula.toml.bak")).unwrap(),
        orig_darcula
    );
    // Missing built-in files are NOT created.
    assert!(!dir.join("themes/gruvbox-dark.toml").exists());
    assert!(!dir.join("keymaps/default.toml").exists());
    // Custom user theme is untouched and has no .bak.
    assert_eq!(
        fs::read_to_string(dir.join("themes/my-custom.toml")).unwrap(),
        orig_custom_theme
    );
    assert!(!dir.join("themes/my-custom.toml.bak").exists());

    let updated_jbgit = fs::read_to_string(dir.join("jbgit.toml")).unwrap();
    let updated_darcula = fs::read_to_string(dir.join("themes/darcula.toml")).unwrap();

    // Second run is a complete no-op: files and .bak backups are NOT modified.
    let report2 = AppConfig::update_config_detailed(Some(dir));
    assert!(!report2.has_errors());
    assert_eq!(report2.updated_count(), 0);
    assert_eq!(report2.up_to_date_count(), 2);
    assert_eq!(
        fs::read_to_string(dir.join("jbgit.toml")).unwrap(),
        updated_jbgit
    );
    assert_eq!(
        fs::read_to_string(dir.join("themes/darcula.toml")).unwrap(),
        updated_darcula
    );
    // Original pre-first-run backups remain untouched!
    assert_eq!(
        fs::read_to_string(dir.join("jbgit.toml.bak")).unwrap(),
        orig_jbgit
    );
    assert_eq!(
        fs::read_to_string(dir.join("themes/darcula.toml.bak")).unwrap(),
        orig_darcula
    );

    // Deleting .bak and re-running still produces no .bak because nothing changed.
    fs::remove_file(dir.join("jbgit.toml.bak")).unwrap();
    let report3 = AppConfig::update_config_detailed(Some(dir));
    assert_eq!(report3.updated_count(), 0);
    assert_eq!(report3.up_to_date_count(), 2);
    assert!(!dir.join("jbgit.toml.bak").exists());
}

#[test]
fn test_update_config_skips_and_reports_unparseable_files_without_blocking_others() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::create_dir_all(dir.join("themes")).unwrap();
    fs::create_dir_all(dir.join("keymaps")).unwrap();

    let broken_toml = "[general\nlanguage = \"unterminated";
    let valid_darcula = "[palette]\nbg_canvas = \"#101010\"\n";
    let invalid_utf8: &[u8] = &[0xFF, 0xFE, 0x00, 0x80];
    fs::write(dir.join("jbgit.toml"), broken_toml).unwrap();
    fs::write(dir.join("themes/darcula.toml"), valid_darcula).unwrap();
    fs::write(dir.join("keymaps/vim.toml"), invalid_utf8).unwrap();
    fs::create_dir(dir.join("themes/gruvbox-dark.toml")).unwrap();

    let report = AppConfig::update_config_detailed(Some(dir));
    assert!(report.has_errors());
    assert_eq!(report.skipped_invalid_count(), 2);
    assert_eq!(report.skipped_io_error_count(), 1);
    assert_eq!(report.skipped_count(), 3);
    assert_eq!(report.updated_count(), 1);
    assert_eq!(report.up_to_date_count(), 0);

    // Broken files left untouched without .bak.
    assert_eq!(
        fs::read_to_string(dir.join("jbgit.toml")).unwrap(),
        broken_toml
    );
    assert!(!dir.join("jbgit.toml.bak").exists());
    assert_eq!(
        fs::read(dir.join("keymaps/vim.toml")).unwrap(),
        invalid_utf8
    );
    assert!(!dir.join("keymaps/vim.toml.bak").exists());

    // Valid sibling file was still updated with backup.
    assert_eq!(
        fs::read_to_string(dir.join("themes/darcula.toml.bak")).unwrap(),
        valid_darcula
    );
    let merged_darcula = fs::read_to_string(dir.join("themes/darcula.toml")).unwrap();
    assert!(merged_darcula.contains("[syntax]"));
    assert!(merged_darcula.contains("bg_canvas = \"#101010\""));
}

#[test]
fn test_update_config_nonexistent_dir_has_no_side_effects() {
    let temp = tempfile::tempdir().unwrap();
    let missing_dir = temp.path().join("does_not_exist");

    let report = AppConfig::update_config_detailed(Some(&missing_dir));
    assert!(!report.has_errors());
    assert_eq!(report.existing_count(), 0);
    assert_eq!(report.missing_count(), BUILTIN_CONFIG_TEMPLATES.len());
    assert!(!missing_dir.exists());
}

#[test]
fn test_commented_optional_field_merges_into_keymap_only_when_absent() {
    // 1. `[keymap]` exists at the top (not adjacent to `[graph]`): `# tree_speed_search = false`
    // must attach to `[keymap]` rather than before `[graph]`, and be idempotent on re-run.
    let with_early_keymap = "[keymap]\npreset = \"vim\"\n\n[commit]\nwarn_crlf = false\n";
    let merged = merge_toml_template(with_early_keymap, DEFAULT_JBGIT_TOML).unwrap();
    let keymap_idx = merged.content.find("[keymap]").unwrap();
    let commit_idx = merged.content.find("[commit]").unwrap();
    let graph_idx = merged.content.find("[graph]").unwrap();
    assert!(keymap_idx < commit_idx && commit_idx < graph_idx);
    assert!(
        merged.content[keymap_idx..commit_idx].contains("# tree_speed_search = false"),
        "expected commented tree_speed_search inside [keymap]:\n{}",
        merged.content
    );
    assert!(
        !merged.content[commit_idx..graph_idx].contains("# tree_speed_search = false"),
        "[graph] must not steal commented tree_speed_search:\n{}",
        merged.content
    );
    let second = merge_toml_template(&merged.content, DEFAULT_JBGIT_TOML).unwrap();
    assert_eq!(second.added_fields, 0);
    assert_eq!(second.content, merged.content);

    // 2. When the user already enabled `tree_speed_search = true`, do NOT add commented default.
    let active_tss = "[keymap]\npreset = \"vim\"\ntree_speed_search = true\n";
    let merged_active = merge_toml_template(active_tss, DEFAULT_JBGIT_TOML).unwrap();
    assert!(
        !merged_active
            .content
            .contains("# tree_speed_search = false")
    );
    assert!(merged_active.content.contains("tree_speed_search = true"));
    assert_eq!(
        merge_toml_template(&merged_active.content, DEFAULT_JBGIT_TOML)
            .unwrap()
            .added_fields,
        0
    );

    // 3. When the user already wrote a commented `# tree_speed_search = true`, do NOT duplicate.
    let user_commented = "[keymap]\npreset = \"vim\"\n# tree_speed_search = true\n";
    let merged_commented = merge_toml_template(user_commented, DEFAULT_JBGIT_TOML).unwrap();
    assert!(
        merged_commented
            .content
            .contains("# tree_speed_search = true")
    );
    assert!(
        !merged_commented
            .content
            .contains("# tree_speed_search = false")
    );
    assert_eq!(
        merge_toml_template(&merged_commented.content, DEFAULT_JBGIT_TOML)
            .unwrap()
            .added_fields,
        0
    );
}

#[test]
fn test_crlf_merge_preserves_multiline_string_lf_values_untouched() {
    let crlf_with_multiline = concat!(
        "[general]\r\n",
        "language = \"en-US\"\r\n",
        "custom_basic = \"\"\"\r\n",
        "line1\n",
        "line2\"\"\"\r\n",
        "custom_literal = '''\r\n",
        "lit1\n",
        "lit2'''\r\n",
    );

    let before: toml::Value = toml::from_str(crlf_with_multiline).unwrap();
    let out = merge_toml_template(crlf_with_multiline, DEFAULT_JBGIT_TOML).unwrap();
    assert!(out.added_fields > 0);
    let after: toml::Value = toml::from_str(&out.content).unwrap();

    assert_eq!(
        after["general"]["custom_basic"].as_str(),
        before["general"]["custom_basic"].as_str(),
        "multiline basic string value must keep embedded LF untouched"
    );
    assert_eq!(
        after["general"]["custom_literal"].as_str(),
        before["general"]["custom_literal"].as_str(),
        "multiline literal string value must keep embedded LF untouched"
    );
    assert_eq!(
        after["general"]["custom_basic"].as_str(),
        Some("line1\nline2")
    );
    assert_eq!(
        after["general"]["custom_literal"].as_str(),
        Some("lit1\nlit2")
    );

    // Structural/comment lines added from template must use CRLF.
    assert!(out.content.contains("[annotate]\r\n"));
    assert!(out.content.contains("gutter_width = 28\r\n"));

    // Second run is a complete no-op.
    let second = merge_toml_template(&out.content, DEFAULT_JBGIT_TOML).unwrap();
    assert_eq!(second.added_fields, 0);
    assert_eq!(second.content, out.content);
}

#[test]
fn test_unwritable_target_does_not_create_or_overwrite_backup() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let jbgit_path = dir.join("jbgit.toml");
    let backup_path = backup_path_for(&jbgit_path);
    let orig = "[general]\nlanguage = \"en-US\"\n";
    fs::write(&jbgit_path, orig).unwrap();

    // Make target read-only; skip if running with elevated privileges that ignore read-only bit.
    let mut perms = fs::metadata(&jbgit_path).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&jbgit_path, perms).unwrap();

    let can_still_open_write = fs::OpenOptions::new().write(true).open(&jbgit_path).is_ok();
    if !can_still_open_write {
        let report1 = AppConfig::update_config_detailed(Some(dir));
        assert!(report1.has_errors());
        assert_eq!(report1.skipped_invalid_count(), 0);
        assert_eq!(report1.skipped_io_error_count(), 1);
        assert!(
            !backup_path.exists(),
            "must not create .bak when target cannot be opened for writing"
        );

        // Even if an older .bak already existed, a failed write must not overwrite it.
        let existing_bak = "# pre-existing backup\n";
        fs::write(&backup_path, existing_bak).unwrap();
        let report2 = AppConfig::update_config_detailed(Some(dir));
        assert_eq!(report2.skipped_io_error_count(), 1);
        assert_eq!(fs::read_to_string(&backup_path).unwrap(), existing_bak);
        assert_eq!(fs::read_to_string(&jbgit_path).unwrap(), orig);
    }

    // Restore writable bit so tempdir cleanup succeeds on all platforms.
    let mut writable = fs::metadata(&jbgit_path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    writable.set_readonly(false);
    fs::set_permissions(&jbgit_path, writable).unwrap();
}

#[test]
fn failed_publish_restores_the_previous_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.bak");
    for has_backup in [false, true] {
        if has_backup {
            fs::write(&path, b"previous").unwrap();
        }
        let failure = replace_with_backup(&path, b"original", || {
            assert_eq!(fs::read(&path).unwrap(), b"original");
            Err(ErrorKind::PermissionDenied.into())
        })
        .unwrap_err();
        assert!(
            matches!(failure, ConfigProblem::Io(err) if err.kind() == ErrorKind::PermissionDenied)
        );
        if has_backup {
            assert_eq!(fs::read(&path).unwrap(), b"previous");
        } else {
            assert!(!path.exists());
        }
    }
}
