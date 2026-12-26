//! Exercise actual command dispatch and configuration loading in isolated child processes.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn global(root: &Path) -> PathBuf {
    root.join(if cfg!(windows) {
        "jbgit/config"
    } else {
        "jbgit"
    })
}

fn isolated(root: &Path, program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(root)
        .env("APPDATA", root)
        .env("XDG_CONFIG_HOME", root)
        .env("HOME", root)
        .env_remove("JBGIT_CONFIG_DIR")
        .env_remove("LC_ALL")
        .env_remove("LC_MESSAGES")
        .env_remove("LANG");
    cmd
}

fn cli(root: &Path) -> Command {
    isolated(root, env!("CARGO_BIN_EXE_jbgit"))
}

#[test]
fn help_respects_language_and_custom_catalogs_without_generating_config() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let user = global(root);
    let overlay = root.join("override");
    let help = || {
        let out = cli(root)
            .arg("--help")
            .env("LANG", "en_US")
            .env("JBGIT_CONFIG_DIR", &overlay)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(help().contains("Usage:"));
    assert!(!user.exists() && !overlay.exists());
    fs::create_dir_all(user.join("locales")).unwrap();
    fs::write(user.join("jbgit.toml"), "[general]\nlanguage='zh-CN'").unwrap();
    assert!(help().contains("用法"));
    fs::create_dir_all(overlay.join("locales")).unwrap();
    fs::write(overlay.join("jbgit.toml"), "[general]\nlanguage='en-GB'").unwrap();
    fs::write(
        user.join("locales/en-GB.toml"),
        "[cli]\ntagline='Custom help'",
    )
    .unwrap();
    assert!(help().starts_with("Custom help"));
    assert!(!overlay.join("jbgit.toml.bak").exists());
}

#[test]
fn argument_errors_use_the_user_catalog_without_migrating_existing_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let user = global(root);
    fs::create_dir_all(user.join("locales")).unwrap();
    let main = user.join("jbgit.toml");
    let original = "[general]\nlanguage='zh-CN'\n";
    fs::write(&main, original).unwrap();
    for (args, expected) in [
        (vec!["--init-config"], "未知选项"),
        (vec!["--update-config"], "未知选项"),
        (vec!["--version", "oops"], "多余参数"),
        (vec!["--update", "oops"], "多余参数"),
        (vec!["repo", "extra"], "多余参数"),
    ] {
        let out = cli(root).args(args).env("LANG", "en-US").output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(error.contains(expected), "{error}");
    }
    fs::write(
        user.join("locales/zh-CN.toml"),
        "[cli]\nunknown_option='Custom {arg}'",
    )
    .unwrap();
    let out = cli(root).arg("--bad").output().unwrap();
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("Custom --bad")
    );
    assert_eq!(fs::read_to_string(main).unwrap(), original);
    assert_eq!(fs::read_dir(user).unwrap().count(), 2);
}

#[test]
#[cfg(windows)]
fn windows_native_ui_language_drives_cli_and_tui_without_environment_settings() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // SAFETY: the system query takes no arguments and returns the user's LANGID.
    let id = unsafe { GetUserDefaultUILanguage() };
    let chinese = id & 0x03ff == 4;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let help = run(cli(root).arg("--help"));
    assert_eq!(help.contains("用法"), chinese, "LANGID {id:#06x}");
    let ui = run(startup(root).env_remove("LANG"));
    assert!(
        ui.contains(if chinese { "ui=zh-CN" } else { "ui=en-US" }),
        "{ui}"
    );
}

#[test]
fn automatic_language_and_noninteractive_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (all, messages, lang, chinese) in [
        ("C.UTF-8", "zh_CN", "zh", false),
        ("  ", "ZH-Hant-TW", "en", true),
        ("", "", "zh_HK.UTF-8", true),
        ("", "", "fr_FR", false),
        ("zhish", "zh", "zh", false),
    ] {
        let out = cli(root)
            .env("LC_ALL", all)
            .env("LC_MESSAGES", messages)
            .env("LANG", lang)
            .arg("--help")
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(text.contains("用法"), chinese, "{text}");
        assert!(!text.contains("--init-config") && !text.contains("--update-config"));
    }
    for (arg, code) in [
        ("--version", 0),
        ("--init-config", 2),
        ("--update-config", 2),
        ("--bad", 2),
    ] {
        let out = cli(root).arg(arg).output().unwrap();
        assert_eq!(out.status.code(), Some(code));
    }
    assert!(
        !cli(root)
            .args(["askpass", "test"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!global(root).exists());
}

// Keep process-wide locale/config changes out of the test runner. The child only
// calls the public startup and configuration APIs, so no terminal is required.
#[test]
fn startup_child() {
    if std::env::var_os("JBGIT_STARTUP_TEST_CHILD").is_none() {
        return;
    }
    let root = std::env::current_dir().unwrap();
    let report = |errors: Vec<(PathBuf, jbgit_tui::config::ConfigProblem)>,
                  ui: &jbgit_tui::AppState| {
        for (path, reason) in errors {
            let reason = reason.localized(&ui.i18n);
            println!("error {}: {reason}", jbgit_tui::cli_path(&path));
        }
    };
    if std::env::var_os("JBGIT_TEST_BIND").is_some() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (repo, session, errors) =
            runtime
                .block_on(runtime.spawn_blocking(move || {
                    jbgit_tui::session::init_interactive_session(root, None)
                }))
                .unwrap();
        report(errors, session.state());
        assert!(repo.handle.is_some());
        runtime.block_on(repo.unbind());
        return;
    }
    let errors = jbgit_tui::config::maintain_user_config(&root);
    let cfg = jbgit_tui::config::AppConfig::load(Some(&root));
    let ui = jbgit_tui::AppState::new_with_config(root, None, cfg);
    report(errors, &ui);
    println!(
        "ui={} tab={:?} preset={:?} rows={} search={} ctrl_k={}",
        ui.i18n.lang,
        ui.config.jbgit.general.default_tab,
        ui.config.keymap.preset,
        ui.config.keymap.footer_max_lines,
        ui.config.keymap.tree_speed_search,
        ui.config
            .keymap
            .global
            .key_bindings
            .iter()
            .filter(|b| b.on == ["<C-k>"] && b.run == jbgit_tui::keymap::KeyAction::TabCommit)
            .count()
    );
}

fn startup(root: &Path) -> Command {
    let mut cmd = isolated(root, std::env::current_exe().unwrap());
    cmd.args(["--exact", "startup_child", "--nocapture"])
        .env("JBGIT_STARTUP_TEST_CHILD", "1")
        .env("LANG", "en-US");
    cmd
}

fn run(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn first_launch_generates_the_same_seven_chinese_templates() {
    for (locale, expected) in [("zh_TW.UTF-8", "zh-CN"), ("en_US", "en-US")] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let log = run(startup(root)
            .env("LANG", locale)
            .env("JBGIT_CONFIG_DIR", ""));
        assert!(
            log.contains(&format!("ui={expected}")) && !log.contains("error "),
            "{log}"
        );
        let dir = global(root);
        for (name, expected) in jbgit_tui::config::BUILTIN_CONFIG_TEMPLATES {
            let text = fs::read_to_string(dir.join(name)).unwrap();
            assert_eq!(text, expected);
            assert!(
                text.lines().any(|l| l.trim().starts_with('#')
                    && l.chars().any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))),
                "{name}"
            );
            if name == "jbgit.toml" {
                assert_eq!(
                    toml::from_str::<toml::Value>(&text).unwrap()["general"]["language"].as_str(),
                    Some("auto")
                );
            }
            assert!(!dir.join(format!("{name}.bak")).exists());
        }
        assert!(!root.join("jbgit.toml").exists());
    }
}

#[test]
fn migration_ignores_translated_comments_and_is_idempotent_under_concurrency() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = global(root);
    fs::create_dir_all(dir.join("themes")).unwrap();
    let main = dir.join("jbgit.toml");
    let backup = dir.join("jbgit.toml.bak");
    let old = "\u{feff}# Personal note\r\nunknown = [3, 1]\r\n[keymap]\r\n# tree_speed_search = true\r\n\r\n[general]\r\n# My workspace\r\ndefault_tab = 'commit' # keep\r\nlanguage='en-US'\r\n";
    fs::write(&main, old).unwrap();
    let custom = dir.join("themes/mine.toml");
    fs::write(&custom, "# untouched").unwrap();
    let children: Vec<_> = (0..4)
        .map(|_| {
            startup(root)
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            log.contains("ui=en-US tab=Commit") && !log.contains("error "),
            "{log}"
        );
    }
    let new = fs::read_to_string(&main).unwrap();
    assert!(new.starts_with('\u{feff}') && !new.replace("\r\n", "").contains('\n'));
    for part in [
        "# Personal note",
        "unknown = [3, 1]",
        "# My workspace",
        "default_tab = 'commit' # keep",
        "flavor = \"darcula\"",
        "[annotate]",
    ] {
        assert!(new.contains(part), "{part}");
    }
    assert_eq!(new.matches("# tree_speed_search =").count(), 1);
    assert_eq!(fs::read(&backup).unwrap(), old.as_bytes());
    assert_eq!(fs::read_to_string(custom).unwrap(), "# untouched");
    assert!(!dir.join("keymaps").exists());
    let stripped = new
        .lines()
        .filter(|l| {
            !l.trim_start_matches('\u{feff}')
                .trim_start()
                .starts_with('#')
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&main, &stripped).unwrap();
    let dates = || [&main, &backup].map(|p| p.metadata().unwrap().modified().unwrap());
    let before = dates();
    assert!(!run(startup(root).env("LANG", "zh_CN")).contains("error "));
    assert_eq!(dates(), before);
    assert_eq!(fs::read_to_string(&main).unwrap(), stripped);
    assert_eq!(fs::read(&backup).unwrap(), old.as_bytes());
}

#[test]
fn sparse_overrides_keep_inheriting_settings_across_launches() {
    for existing in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = global(root);
        let overlay = root.join("override");
        fs::create_dir_all(dir.join("keymaps")).unwrap();
        let lower = dir.join("jbgit.toml");
        fs::write(
            &lower,
            "[general]\nlanguage='zh-CN'\ndefault_tab='commit'\n[keymap]\npreset='jetbrains'\n",
        )
        .unwrap();
        fs::write(dir.join("keymaps/default.toml"), "footer_max_lines = 5\n").unwrap();
        if existing {
            fs::create_dir(&overlay).unwrap();
            fs::write(
                overlay.join("jbgit.toml"),
                "[general]\nflavor='gruvbox-dark'\n",
            )
            .unwrap();
        }
        let launch = || run(startup(root).env("JBGIT_CONFIG_DIR", &overlay));
        let first = launch();
        assert!(
            first.contains("ui=zh-CN tab=Commit preset=Jetbrains rows=5 search=true"),
            "{first}"
        );
        let saved = fs::read(overlay.join("jbgit.toml")).unwrap();
        fs::write(
            &lower,
            "[general]\nlanguage='en-US'\ndefault_tab='console'\n[keymap]\npreset='vim'\n",
        )
        .unwrap();
        fs::write(dir.join("keymaps/default.toml"), "footer_max_lines = 3\n").unwrap();
        let second = launch();
        assert!(
            second.contains("ui=en-US tab=Console preset=Vim rows=3 search=false"),
            "{second}"
        );
        assert_eq!(fs::read(overlay.join("jbgit.toml")).unwrap(), saved);
        assert!(!dir.join("jbgit.toml.bak").exists());
        let repo = root.join(".jbgit");
        fs::create_dir(&repo).unwrap();
        let original = "[general]\nlanguage='zh-CN'\ndefault_tab='stash'\n";
        fs::write(repo.join("config.toml"), original).unwrap();
        assert!(launch().contains("ui=zh-CN tab=Stash"));
        assert_eq!(
            fs::read_to_string(repo.join("config.toml")).unwrap(),
            original
        );
        assert_eq!(fs::read_dir(repo).unwrap().count(), 1);
    }
}

#[test]
fn partial_named_preset_preserves_unrelated_builtin_bindings_and_scalars() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let user = global(root);
    let overlay = root.join("override");
    for dir in [&user, &overlay] {
        fs::create_dir_all(dir.join("keymaps")).unwrap();
    }
    fs::write(user.join("jbgit.toml"), "[keymap]\npreset='jetbrains'").unwrap();
    let launch = || run(startup(root).env("JBGIT_CONFIG_DIR", &overlay));
    let file = overlay.join("keymaps/jetbrains.toml");
    assert!(launch().contains("search=true ctrl_k=1"));
    fs::write(&file, "footer_max_lines=4\n[global]\n").unwrap();
    assert!(launch().contains("rows=4 search=true ctrl_k=1"));
    let lower = user.join("keymaps/jetbrains.toml");
    fs::write(&lower, "tree_speed_search=false").unwrap();
    assert!(launch().contains("rows=4 search=false ctrl_k=1"));
    fs::write(&lower, "tree_speed_search=true").unwrap();
    assert!(launch().contains("rows=4 search=true ctrl_k=1"));
    fs::write(
        &file,
        "[global]\nprepend_keymap=[{ on='<C-k>',run='noop' }]",
    )
    .unwrap();
    assert!(launch().contains("search=true ctrl_k=0"));
}

#[test]
fn global_maintenance_does_not_mask_preset_scalars() {
    for existing in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let user = global(root);
        fs::create_dir_all(user.join("keymaps")).unwrap();
        if existing {
            fs::write(user.join("jbgit.toml"), "[general]\ndefault_tab='commit'").unwrap();
        }
        fs::write(user.join("keymaps/default.toml"), "footer_max_lines=4").unwrap();
        assert!(run(&mut startup(root)).contains("rows=4"));
        let main = user.join("jbgit.toml");
        fs::write(
            &main,
            "[keymap]\nfooter_max_lines=2\ntree_speed_search=false",
        )
        .unwrap();
        assert!(run(&mut startup(root)).contains("rows=2 search=false"));
        let repo = root.join(".jbgit/keymaps");
        fs::create_dir_all(&repo).unwrap();
        for rows in [5, 3] {
            fs::write(
                repo.join("default.toml"),
                format!("footer_max_lines={rows}\ntree_speed_search=true"),
            )
            .unwrap();
            assert!(run(&mut startup(root)).contains(&format!("rows={rows} search=true")));
        }
    }
}

#[test]
fn override_aliasing_global_does_not_pin_defaults_above_the_repository() {
    for alias in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let user = global(root);
        fs::create_dir_all(&user).unwrap();
        fs::create_dir(root.join(".jbgit")).unwrap();
        let repo = root.join(".jbgit/config.toml");
        fs::write(&repo, "[general]\nlanguage='zh-CN'\ndefault_tab='commit'").unwrap();
        let target = if alias {
            let link = root.join("alias");
            #[cfg(unix)]
            std::os::unix::fs::symlink(&user, &link).unwrap();
            #[cfg(windows)]
            if let Err(error) = std::os::windows::fs::symlink_dir(&user, &link) {
                assert_eq!(error.raw_os_error(), Some(1314));
                continue;
            }
            fs::write(user.join("jbgit.toml"), "[general]\nflavor='darcula'").unwrap();
            link
        } else {
            user.clone()
        };
        let launch = || run(startup(root).env("JBGIT_CONFIG_DIR", &target));
        assert!(launch().contains("ui=zh-CN tab=Commit"));
        fs::write(&repo, "[general]\nlanguage='en-US'\ndefault_tab='stash'").unwrap();
        assert!(launch().contains("ui=en-US tab=Stash"));
        fs::write(user.join("jbgit.toml"), "[general]\nlanguage='zh-CN'").unwrap();
        assert!(launch().contains("ui=zh-CN tab=Stash"));
    }
}

#[test]
fn simultaneous_first_launch_does_not_materialize_an_override() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let a = root.join("A");
    let b = root.join("B");
    let overlay = root.join("shared");
    fs::create_dir_all(a.join(".jbgit")).unwrap();
    fs::create_dir(&b).unwrap();
    fs::write(
        a.join(".jbgit/config.toml"),
        "[general]\ndefault_tab='commit'",
    )
    .unwrap();
    let children: Vec<_> = [&a, &b, &a, &b]
        .into_iter()
        .map(|dir| {
            let child = startup(root)
                .current_dir(dir)
                .env("JBGIT_CONFIG_DIR", &overlay)
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            (child, if dir == &a { "tab=Commit" } else { "tab=Log" })
        })
        .collect();
    for (child, expected) in children {
        let out = child.wait_with_output().unwrap();
        let log = String::from_utf8(out.stdout).unwrap();
        assert!(
            out.status.success() && log.contains(expected) && !log.contains("error "),
            "{log}"
        );
    }
    for (name, _) in jbgit_tui::config::BUILTIN_CONFIG_TEMPLATES {
        let text = fs::read_to_string(overlay.join(name)).unwrap();
        assert!(
            toml::from_str::<toml::Table>(&text).unwrap().is_empty(),
            "{name}"
        );
        assert!(!overlay.join(format!("{name}.bak")).exists());
    }
}

#[test]
fn shared_override_keeps_inheriting_across_repositories_and_late_global_config() {
    for partial in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let a = root.join("A");
        let b = root.join("B");
        let overlay = root.join("override");
        fs::create_dir_all(a.join(".jbgit")).unwrap();
        fs::create_dir(&b).unwrap();
        if partial {
            fs::create_dir(&overlay).unwrap();
            fs::write(overlay.join("jbgit.toml"), "[general]\nflavor='darcula'\n").unwrap();
        }
        fs::write(
            a.join(".jbgit/config.toml"),
            "[general]\nlanguage='zh-CN'\ndefault_tab='commit'\n[keymap]\npreset='jetbrains'\n",
        )
        .unwrap();
        let launch = |repo: &Path| {
            let mut cmd = startup(root);
            cmd.current_dir(repo).env("JBGIT_CONFIG_DIR", &overlay);
            cmd
        };
        let expected = "ui=zh-CN tab=Commit preset=Jetbrains";
        assert!(run(&mut launch(&a)).contains(expected));
        let saved = fs::read(overlay.join("jbgit.toml")).unwrap();
        assert!(run(&mut launch(&b)).contains("ui=en-US tab=Log"));
        assert!(run(&mut launch(&a)).contains(expected));
        fs::create_dir_all(global(root)).unwrap();
        fs::write(
            global(root).join("jbgit.toml"),
            "[general]\nlanguage='zh-CN'\ndefault_tab='console'\n[keymap]\npreset='vim'",
        )
        .unwrap();
        assert!(run(&mut launch(&b)).contains("ui=zh-CN tab=Console preset=Vim"));
        assert_eq!(fs::read(overlay.join("jbgit.toml")).unwrap(), saved);
        for (name, _) in jbgit_tui::config::BUILTIN_CONFIG_TEMPLATES {
            assert!(!overlay.join(format!("{name}.bak")).exists());
        }
    }
}

#[test]
fn invalid_colors_and_bindings_are_reported_without_rewriting_presets() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = global(root);
    fs::create_dir_all(dir.join("themes")).unwrap();
    fs::create_dir_all(dir.join("keymaps")).unwrap();
    let files = [
        ("themes/darcula.toml", "[palette]\nbg_canvas='中文'"),
        ("themes/gruvbox-dark.toml", "[graph]\ntracks=[{fg='XYZ'}]"),
        (
            "keymaps/default.toml",
            "[global]\nkey_bindings=[{on=[],run='quit'}]",
        ),
        (
            "keymaps/vim.toml",
            "[diff]\nappend_keymap=[{on='a',run='unknown-action'}]",
        ),
    ];
    for (name, text) in files {
        fs::write(dir.join(name), text).unwrap();
    }
    let log = run(&mut startup(root));
    for (name, text) in files {
        assert!(log.contains(name.split('/').next_back().unwrap()), "{log}");
        assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), text);
        assert!(!dir.join(format!("{name}.bak")).exists());
    }
    assert!(dir.join("jbgit.toml").is_file());
}

#[test]
fn invalid_values_preserve_original_and_backup_and_allow_valid_siblings() {
    for (key, invalid) in [
        ("log_ratio", "[layout]\nlog_ratio=[0,0,0]"),
        ("console_ratio", "[layout]\nconsole_ratio=[5]"),
        ("default_tab", "[general]\ndefault_tab='nonsense'"),
        ("backend", "[graph]\nbackend='invalid'"),
        ("whitespace", "[diff]\nwhitespace='invalid'"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let user = global(root);
        fs::create_dir_all(user.join("themes")).unwrap();
        let main = user.join("jbgit.toml");
        let bak = user.join("jbgit.toml.bak");
        let text = format!("[keymap]\nfooter_max_lines=4\n{invalid}\n");
        fs::write(&main, &text).unwrap();
        fs::write(&bak, "previous").unwrap();
        fs::write(user.join("themes/darcula.toml"), "[palette]\n").unwrap();
        let log = run(&mut startup(root));
        assert!(
            log.contains("error ") && log.contains(key) && log.contains("rows=4"),
            "{log}"
        );
        assert_eq!(fs::read_to_string(&main).unwrap(), text);
        assert_eq!(fs::read_to_string(&bak).unwrap(), "previous");
        assert!(user.join("themes/darcula.toml.bak").is_file());
    }
}

#[test]
#[cfg(windows)]
fn sharing_violation_restores_backup_and_allows_themes_to_upgrade() {
    use std::os::windows::fs::OpenOptionsExt;
    for has_backup in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = global(root);
        fs::create_dir_all(dir.join("themes")).unwrap();
        fs::write(dir.join("themes/darcula.toml"), "[palette]\n").unwrap();
        let main = dir.join("jbgit.toml");
        let backup = dir.join("jbgit.toml.bak");
        let original = "[general]\ndefault_tab='console'\n";
        fs::write(&main, original).unwrap();
        if has_backup {
            fs::write(&backup, "older backup").unwrap();
        }
        let snapshot = |path: &Path| {
            fs::read(path)
                .ok()
                .map(|bytes| (bytes, fs::metadata(path).unwrap().modified().unwrap()))
        };
        let before = (snapshot(&main), snapshot(&backup));
        // Allow reads and writes, but deny the rename at the final publication step.
        let _handle = fs::File::options()
            .read(true)
            .share_mode(3)
            .open(&main)
            .unwrap();
        let log = run(&mut startup(root));
        assert!(
            log.contains("error ") && log.contains("tab=Console"),
            "{log}"
        );
        assert_eq!((snapshot(&main), snapshot(&backup)), before);
        assert_eq!(backup.exists(), has_backup);
        assert!(dir.join("themes/darcula.toml.bak").is_file());
    }
}

#[test]
fn backup_failure_uses_the_repository_language() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let user = global(root);
    fs::create_dir_all(user.join("jbgit.toml.bak")).unwrap();
    fs::create_dir(root.join(".jbgit")).unwrap();
    fs::write(
        root.join(".jbgit/config.toml"),
        "[general]\nlanguage='zh-CN'",
    )
    .unwrap();
    fs::write(user.join("jbgit.toml"), "[general]\nlanguage='en-US'").unwrap();
    let output = run(&mut startup(root));
    assert!(
        output.contains("无法替换备份") && output.contains("jbgit.toml.bak"),
        "{output}"
    );
}

#[test]
fn invalid_files_and_failed_backups_do_not_block_valid_siblings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = global(root);
    fs::create_dir_all(dir.join("themes")).unwrap();
    fs::create_dir_all(dir.join("keymaps")).unwrap();
    let main = dir.join("jbgit.toml");
    let original = "[general]\ndefault_tab='stash'\n";
    fs::write(&main, original).unwrap();
    fs::create_dir(dir.join("jbgit.toml.bak")).unwrap();
    fs::write(dir.join("themes/darcula.toml"), "[palette\n").unwrap();
    fs::write(
        dir.join("themes/gruvbox-dark.toml"),
        "[palette]\nbg_canvas=123",
    )
    .unwrap();
    fs::write(dir.join("keymaps/vim.toml"), "tree_speed_search = true").unwrap();
    let log = run(&mut startup(root));
    for expected in [
        "jbgit.toml.bak",
        "darcula.toml",
        "gruvbox-dark.toml",
        "tab=Stash",
    ] {
        assert!(log.contains(expected), "{log}");
    }
    assert_eq!(fs::read_to_string(&main).unwrap(), original);
    assert_eq!(
        fs::read_to_string(dir.join("themes/darcula.toml")).unwrap(),
        "[palette\n"
    );
    assert!(!dir.join("themes/gruvbox-dark.toml.bak").exists());
    assert_eq!(
        fs::read_to_string(dir.join("keymaps/vim.toml.bak")).unwrap(),
        "tree_speed_search = true"
    );
}

#[test]
fn recent_store_cannot_truncate_a_linked_repository_config() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    jbgit_engine::init_repository_sync(root, None).unwrap();
    let user = global(root);
    fs::create_dir_all(&user).unwrap();
    fs::create_dir(root.join(".jbgit")).unwrap();
    let config = root.join(".jbgit/config.toml");
    let original = "[general]\ndefault_tab='commit'\n";
    fs::write(&config, original).unwrap();
    let recent = user.join("recent-repos.toml");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&config, &recent).unwrap();
    #[cfg(windows)]
    if let Err(err) = std::os::windows::fs::symlink_file(&config, &recent) {
        // Machines without the symlink privilege still exercise shared file identity.
        assert_eq!(err.raw_os_error(), Some(1314));
        fs::hard_link(&config, &recent).unwrap();
    }
    run(startup(root).env("JBGIT_TEST_BIND", "1"));
    assert_eq!(fs::read_to_string(&config).unwrap(), original);
}

#[test]
fn reverse_preset_alias_skips_only_the_shared_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let user = global(root);
    let themes = user.join("themes");
    fs::create_dir_all(&themes).unwrap();
    fs::create_dir(root.join(".jbgit")).unwrap();
    let link = root.join(".jbgit/themes");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&themes, &link).unwrap();
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_dir(&themes, &link) {
        assert_eq!(error.raw_os_error(), Some(1314));
        return;
    }
    fs::write(themes.join("darcula.toml"), "[palette]").unwrap();
    let log = run(&mut startup(root));
    assert!(
        log.contains("error ") && log.contains("darcula.toml"),
        "{log}"
    );
    assert_eq!(
        fs::read_to_string(themes.join("darcula.toml")).unwrap(),
        "[palette]"
    );
    assert_eq!(fs::read_dir(themes).unwrap().count(), 1);
    assert!(user.join("jbgit.toml").is_file());
    assert!(user.join("keymaps/default.toml").is_file());
}

#[test]
fn reverse_directory_alias_protects_config_and_recent_store_from_nested_launches() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    jbgit_engine::init_repository_sync(root, None).unwrap();
    let shared = root.join("shared");
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::create_dir(&shared).unwrap();
    let repo_config = root.join(".jbgit");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&shared, &repo_config).unwrap();
    #[cfg(windows)]
    if let Err(err) = std::os::windows::fs::symlink_dir(&shared, &repo_config) {
        assert_eq!(err.raw_os_error(), Some(1314));
        eprintln!("directory symlink privilege unavailable");
        return;
    }
    for target in [shared.clone(), shared.join("child")] {
        let log = run(startup(root)
            .current_dir(&nested)
            .env("JBGIT_CONFIG_DIR", target)
            .env("JBGIT_TEST_BIND", "1"));
        assert!(log.contains("error "), "{log}");
        assert_eq!(fs::read_dir(&shared).unwrap().count(), 0);
    }
}

#[test]
fn refuses_repository_overrides_and_accepts_a_user_directory_with_parent_components() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(repo.join(".git")).unwrap();
    let protected = repo.join(".jbgit");
    let log = run(startup(&repo).env("JBGIT_CONFIG_DIR", &protected));
    assert!(log.contains("error "), "{log}");
    assert!(!protected.exists());
    let log = run(startup(&repo).env("JBGIT_CONFIG_DIR", "../user"));
    assert!(!log.contains("error "), "{log}");
    assert!(root.join("user/jbgit.toml").is_file());
}

#[cfg(unix)]
#[test]
fn cannot_migrate_a_linked_preset_outside_the_user_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = global(root);
    fs::create_dir_all(&dir).unwrap();
    let external = root.join("external");
    fs::create_dir(&external).unwrap();
    std::os::unix::fs::symlink(&external, dir.join("themes")).unwrap();
    assert!(run(&mut startup(root)).contains("darcula.toml"));
    assert_eq!(fs::read_dir(external).unwrap().count(), 0);
}

#[test]
fn failed_terminal_setup_never_creates_or_migrates_configuration() {
    use std::process::Stdio;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let user = global(root);
    let original = "[general]\ndefault_tab='commit'\n";
    for existing in [false, true] {
        if existing {
            fs::create_dir_all(&user).unwrap();
            fs::write(user.join("jbgit.toml"), original).unwrap();
        }
        let mut cmd = cli(root);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0000_0008); // DETACHED_PROCESS, no console handles
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: setsid is async-signal-safe, and detaches the controlling tty.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setsid() < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        assert!(!cmd.status().unwrap().success());
        if existing {
            assert_eq!(
                fs::read_to_string(user.join("jbgit.toml")).unwrap(),
                original
            );
            assert_eq!(fs::read_dir(&user).unwrap().count(), 1);
        } else {
            assert!(!user.exists());
        }
    }
}

// Use an isolated Windows console or Unix pseudoterminal. Keep the terminal
// alive until the main file is published and always reap the process.
#[test]
fn interactive_command_initializes_files_before_the_event_loop() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut cmd = cli(root);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(unix)]
    let mut master = {
        use std::os::fd::{AsRawFd, FromRawFd};
        let (mut master, mut slave) = (-1, -1);
        let mut size = libc::winsize {
            ws_row: 32,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty initializes both descriptors on success. Each is
        // handed to File exactly once and kept alive for the child.
        let (master, slave) = unsafe {
            assert_eq!(
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &raw mut size
                ),
                0
            );
            (fs::File::from_raw_fd(master), fs::File::from_raw_fd(slave))
        };
        cmd.stdin(slave.try_clone().unwrap()).stdout(slave);
        // SAFETY: the master is open and F_SETFL takes an integer flag.
        let rc = unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        assert_eq!(rc, 0);
        master
    };
    #[cfg(unix)]
    let mut query = [0; 4];
    let mut child = cmd.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let dir = global(root);
    while Instant::now() < deadline
        && !dir.join("jbgit.toml").exists()
        && child.try_wait().unwrap().is_none()
    {
        #[cfg(unix)]
        {
            use std::io::{ErrorKind, Read, Write};
            // A PTY transports bytes but does not answer cursor position
            // queries. Report the home position, even for split queries.
            let mut buf = [0; 4096];
            match master.read(&mut buf) {
                Ok(n) => {
                    for &byte in &buf[..n] {
                        query.rotate_left(1);
                        query[3] = byte;
                        if &query == b"\x1b[6n" {
                            master.write_all(b"\x1b[1;1R").unwrap();
                        }
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                Err(e) => panic!("reading PTY: {e}"),
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    if child.try_wait().unwrap().is_none() {
        let _ = child.kill();
    }
    let status = child.wait().unwrap();
    for (name, _) in jbgit_tui::config::BUILTIN_CONFIG_TEMPLATES {
        assert!(dir.join(name).is_file(), "missing {name}, child {status}");
    }
}
