use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn jbgit_bin() -> &'static str {
    env!("CARGO_BIN_EXE_jbgit")
}

/// Returns `(env_var_name, expected_global_config_dir)` for an isolated temp root.
fn isolated_config_env(root: &Path) -> (&'static str, PathBuf) {
    #[cfg(windows)]
    {
        ("APPDATA", root.join("jbgit").join("config"))
    }
    #[cfg(not(windows))]
    {
        ("XDG_CONFIG_HOME", root.join("jbgit"))
    }
}

fn run_update_config(root: &Path) -> Output {
    let (env_key, _) = isolated_config_env(root);
    Command::new(jbgit_bin())
        .arg("--update-config")
        .env(env_key, root)
        .env("LC_ALL", "en_US.UTF-8")
        .env("LANG", "en_US.UTF-8")
        .output()
        .expect("spawn jbgit --update-config")
}

#[test]
fn cli_prints_native_config_paths_without_debug_escaping() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("配置 files");
    let (env_key, dir) = isolated_config_env(&root);
    let file = dir.join("themes").join("darcula.toml");
    let init = Command::new(jbgit_bin())
        .arg("--init-config")
        .env(env_key, &root)
        .output()
        .unwrap();
    assert!(init.status.success());
    let stdout = String::from_utf8(init.stdout).unwrap();
    assert!(
        stdout
            .lines()
            .any(|line| line.ends_with(file.to_str().unwrap())),
        "{stdout}"
    );

    fs::write(&file, "[palette]\n").unwrap();
    let update = run_update_config(&root);
    assert!(update.status.success());
    let stdout = String::from_utf8(update.stdout).unwrap();
    assert!(
        stdout.contains(&format!("{} (+", file.display())),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("backup: {}.bak)", file.display())),
        "{stdout}"
    );
}

#[test]
fn init_and_backup_errors_show_native_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("配置 files");
    let (env_key, dir) = isolated_config_env(&root);
    fs::create_dir_all(&dir).unwrap();
    // Block creation of the themes directory with a regular file.
    let themes = dir.join("themes");
    fs::write(&themes, "").unwrap();
    let init = Command::new(jbgit_bin())
        .arg("--init-config")
        .env(env_key, &root)
        .output()
        .unwrap();
    assert!(!init.status.success());
    let stderr = String::from_utf8(init.stderr).unwrap();
    assert!(
        stderr.ends_with(&format!("{}\n", themes.display())),
        "{stderr}"
    );

    fs::remove_file(&themes).unwrap();
    fs::create_dir(&themes).unwrap();
    let file = themes.join("darcula.toml");
    fs::write(&file, "[palette]\n").unwrap();
    let backup = themes.join("darcula.toml.bak");
    fs::create_dir(&backup).unwrap();
    let update = run_update_config(&root);
    assert!(!update.status.success());
    let stderr = String::from_utf8(update.stderr).unwrap();
    assert!(
        stderr.contains(&format!("{}:", backup.display())),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "[palette]\n");
}

#[test]
fn cli_update_config_merges_backs_up_is_idempotent_and_reports_invalid_files() {
    let temp = tempfile::tempdir().unwrap();
    let (_, config_dir) = isolated_config_env(temp.path());

    // 1. No existing files -> exit 0, no directory/files created.
    let out0 = run_update_config(temp.path());
    assert!(
        out0.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out0.stderr)
    );
    assert!(!config_dir.exists());

    // 2. Populate old user files.
    fs::create_dir_all(config_dir.join("themes")).unwrap();
    fs::create_dir_all(config_dir.join("keymaps")).unwrap();

    let orig_jbgit = "# keep my comment\n[general]\nlanguage = \"en-US\"\n";
    let orig_theme = "[palette]\nbg_canvas = \"#121212\"\n";
    let orig_keymap =
        "[global]\nkey_bindings = [\n    { on = [ \"q\" ], run = \"quit\", desc = \"Quit\" },\n]\n";
    fs::write(config_dir.join("jbgit.toml"), orig_jbgit).unwrap();
    fs::write(config_dir.join("themes/darcula.toml"), orig_theme).unwrap();
    fs::write(config_dir.join("keymaps/default.toml"), orig_keymap).unwrap();

    let out1 = run_update_config(temp.path());
    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert_eq!(
        fs::read_to_string(config_dir.join("jbgit.toml.bak")).unwrap(),
        orig_jbgit
    );
    assert_eq!(
        fs::read_to_string(config_dir.join("themes/darcula.toml.bak")).unwrap(),
        orig_theme
    );
    assert_eq!(
        fs::read_to_string(config_dir.join("keymaps/default.toml.bak")).unwrap(),
        orig_keymap
    );

    let merged_jbgit = fs::read_to_string(config_dir.join("jbgit.toml")).unwrap();
    assert!(merged_jbgit.contains("# keep my comment"));
    assert!(merged_jbgit.contains("language = \"en-US\""));
    assert!(merged_jbgit.contains("[annotate]"));
    assert!(merged_jbgit.contains("diff_dock = \"details\""));

    let merged_theme = fs::read_to_string(config_dir.join("themes/darcula.toml")).unwrap();
    assert!(merged_theme.contains("bg_canvas = \"#121212\""));
    assert!(merged_theme.contains("[syntax]"));

    let merged_keymap = fs::read_to_string(config_dir.join("keymaps/default.toml")).unwrap();
    assert!(merged_keymap.contains("tree_speed_search = false"));
    assert!(merged_keymap.contains("[notification]"));

    // 3. Repeat run -> exit 0, files and backups untouched.
    let out2 = run_update_config(temp.path());
    assert!(
        out2.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(
        fs::read_to_string(config_dir.join("jbgit.toml")).unwrap(),
        merged_jbgit
    );
    assert_eq!(
        fs::read_to_string(config_dir.join("jbgit.toml.bak")).unwrap(),
        orig_jbgit
    );

    // 4. Add an unparseable file and a non-regular file (I/O error) alongside a fresh old file ->
    // exit 1, broken files skipped & reported accurately, valid file still updated.
    let broken = "[broken\nkey = ";
    let old_vim = "[diff]\nprepend_keymap = []\n";
    fs::write(config_dir.join("themes/gruvbox-dark.toml"), broken).unwrap();
    fs::create_dir(config_dir.join("themes/catppuccin-mocha.toml")).unwrap();
    fs::write(config_dir.join("keymaps/vim.toml"), old_vim).unwrap();

    let out3 = run_update_config(temp.path());
    assert!(
        !out3.status.success(),
        "expected non-zero exit when a file fails to parse or hits I/O error"
    );
    let stderr3 = String::from_utf8_lossy(&out3.stderr);
    assert!(
        stderr3.contains("Skipped unparseable file") && stderr3.contains("gruvbox-dark.toml"),
        "expected broken TOML reported as unparseable on stderr, got: {stderr3}"
    );
    assert!(
        stderr3.contains("I/O error") && stderr3.contains("catppuccin-mocha.toml"),
        "expected directory reported as I/O error on stderr, got: {stderr3}"
    );
    assert_eq!(
        fs::read_to_string(config_dir.join("themes/gruvbox-dark.toml")).unwrap(),
        broken
    );
    assert!(!config_dir.join("themes/gruvbox-dark.toml.bak").exists());
    assert_eq!(
        fs::read_to_string(config_dir.join("keymaps/vim.toml.bak")).unwrap(),
        old_vim
    );
    assert!(
        fs::read_to_string(config_dir.join("keymaps/vim.toml"))
            .unwrap()
            .contains("append_keymap")
    );
}
