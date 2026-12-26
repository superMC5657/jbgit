//! Only the interactive entry point calls maintenance. Configuration discovery
//! and loading are read-only, including when switching repositories.
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use super::{
    BUILTIN_CONFIG_TEMPLATES, ConfigFileUpdateStatus, discovery, global_config_dir, update,
};

/// Resolve messages only after the repository's language and catalog are loaded.
#[derive(Debug)]
pub enum ConfigProblem {
    Io(io::Error),
    Invalid(String),
    InvalidColor(String),
    InvalidBinding(String),
    NoUserDirectory,
    RepositoryDirectory,
    PresetDirectory,
    NotRegular,
    InvalidLock,
    Changed,
    Backup(PathBuf),
    Rollback {
        publish: io::Error,
        restore: io::Error,
    },
}

impl From<io::Error> for ConfigProblem {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl ConfigProblem {
    pub fn localized(&self, i18n: &crate::i18n::I18n) -> String {
        match self {
            Self::Io(err) => err.to_string(),
            Self::Invalid(reason) => i18n.t_fmt("cli.config_invalid", &[("reason", reason)]),
            Self::InvalidColor(value) => i18n.t_fmt("cli.config_color", &[("value", value)]),
            Self::InvalidBinding(value) => i18n.t_fmt("cli.config_binding", &[("value", value)]),
            Self::NoUserDirectory => i18n.t("cli.config_no_user_dir").into(),
            Self::RepositoryDirectory => i18n.t("cli.config_repository").into(),
            Self::PresetDirectory => i18n.t("cli.config_preset_dir").into(),
            Self::NotRegular => i18n.t("cli.config_not_regular").into(),
            Self::InvalidLock => i18n.t("cli.config_invalid_lock").into(),
            Self::Changed => i18n.t("cli.config_changed").into(),
            Self::Backup(path) => {
                i18n.t_fmt("cli.config_backup", &[("path", &crate::cli_path(path))])
            }
            Self::Rollback { publish, restore } => i18n.t_fmt(
                "cli.config_rollback",
                &[
                    ("publish", &publish.to_string()),
                    ("restore", &restore.to_string()),
                ],
            ),
        }
    }
}

pub(crate) fn user_dir() -> PathBuf {
    discovery::override_dir().unwrap_or_else(global_config_dir)
}

/// Resolve the existing part before making directories. This also protects
/// recent-repos.toml when a path aliases a repository's .jbgit directory.
pub(crate) struct UserDirectory {
    pub path: PathBuf,
    protected: Vec<PathBuf>,
}

impl UserDirectory {
    fn check(&self, path: &Path) -> Result<(), ConfigProblem> {
        if path.ancestors().any(|ancestor| {
            self.protected
                .iter()
                .any(|protected| jbgit_core::same_path(ancestor, protected))
        }) {
            return Err(ConfigProblem::RepositoryDirectory);
        }
        Ok(())
    }
}

pub(crate) fn writable_dir(workdir: &Path) -> Result<UserDirectory, ConfigProblem> {
    let dir = user_dir();
    if dir.is_relative() && discovery::override_dir().is_none() {
        return Err(ConfigProblem::NoUserDirectory);
    }
    let absolute = std::path::absolute(dir)?;
    let mut ancestor = absolute.as_path();
    let mut missing = Vec::new();
    let mut destination = loop {
        match ancestor.canonicalize() {
            Ok(resolved) => break resolved,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                if fs::symlink_metadata(ancestor).is_ok() {
                    return Err(err.into());
                }
                missing.push(ancestor.file_name().ok_or(err)?);
                ancestor = ancestor
                    .parent()
                    .ok_or_else(|| io::Error::from(ErrorKind::NotFound))?;
            }
            Err(err) => return Err(err.into()),
        }
    };
    destination.extend(missing.into_iter().rev());
    // Reverse links can alias just one preset directory. Do not let a
    // shared themes/ directory prevent unrelated keymap updates.
    let repo = workdir.join(".jbgit");
    let mut protected = Vec::new();
    for path in [
        repo.join("themes"),
        repo.join("keymaps"),
        repo.join("locales"),
        repo,
    ] {
        match path.canonicalize() {
            Ok(path) => protected.push(path),
            Err(err)
                if err.kind() == ErrorKind::NotFound && fs::symlink_metadata(&path).is_err() => {}
            Err(err) => return Err(err.into()),
        }
    }
    for component in absolute.ancestors().chain(destination.ancestors()) {
        if component
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case(".jbgit"))
            && let Some(root) = component.parent()
            && (root.join(".git").try_exists()?
                || (root.join("HEAD").try_exists()?
                    && jbgit_engine::RepoLocation::discover(root).is_ok_and(|r| r.is_bare)))
        {
            return Err(ConfigProblem::RepositoryDirectory);
        }
    }
    let dir = UserDirectory {
        path: destination,
        protected,
    };
    dir.check(&dir.path)?;
    Ok(dir)
}

/// Create the standard files on first use, then migrate only existing files.
/// Return nonfatal failures for the startup notice and Console.
pub fn maintain_user_config(target: &Path) -> Vec<(PathBuf, ConfigProblem)> {
    let location = jbgit_engine::RepoLocation::discover(target).ok();
    let workdir = location
        .as_ref()
        .map_or(target, |loc| loc.workdir.as_path());
    maintain_in_workdir(workdir)
}

pub(crate) fn maintain_in_workdir(workdir: &Path) -> Vec<(PathBuf, ConfigProblem)> {
    let dir = match writable_dir(workdir) {
        Ok(dir) => dir,
        Err(err) => return vec![(user_dir(), err)],
    };
    if let Err(err) = fs::create_dir_all(&dir.path) {
        return vec![(dir.path, err.into())];
    }
    let primary = dir.path.join("jbgit.toml");
    let fresh = matches!(fs::symlink_metadata(&primary), Err(e) if e.kind() == ErrorKind::NotFound);
    // An override is always read above the repository, even if it aliases
    // the global directory. Never turn omissions into explicit preferences.
    let sparse = discovery::override_dir().is_some();
    let mut errors = Vec::new();
    // Publish the main file last. An interrupted first launch can resume safely.
    let (main, presets) = BUILTIN_CONFIG_TEMPLATES.split_at(1);
    for &(name, template) in presets.iter().chain(main) {
        let path = dir.path.join(name);
        if let Err(err) = maintain_file(&dir, &path, template, fresh, sparse) {
            errors.push((path, err));
        }
    }
    errors
}

fn maintain_file(
    dir: &UserDirectory,
    path: &Path,
    template: &str,
    fresh: bool,
    sparse: bool,
) -> Result<(), ConfigProblem> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::from(ErrorKind::InvalidInput))?;
    if parent != dir.path {
        dir.check(parent)?;
        match fs::symlink_metadata(parent) {
            Ok(meta) if meta.is_dir() && parent.canonicalize()? == parent => {}
            Ok(_) => return Err(ConfigProblem::PresetDirectory),
            Err(err) if fresh && err.kind() == ErrorKind::NotFound => fs::create_dir_all(parent)?,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        }
    }
    match update::update_existing(path, (!sparse).then_some(template))? {
        ConfigFileUpdateStatus::Missing if fresh => {
            // In a higher-priority layer, materializing any inherited defaults
            // would pin them, even if the lower layer later changed.
            let example;
            let contents = if sparse {
                example = commented_example(template);
                &example
            } else {
                template
            };
            match update::stage(path, contents.as_bytes())?.persist_noclobber(path) {
                Ok(_) => Ok(()),
                Err(err) if err.error.kind() == ErrorKind::AlreadyExists => Ok(()),
                Err(err) => Err(err.error.into()),
            }
        }
        _ => Ok(()),
    }
}

fn commented_example(template: &str) -> String {
    let mut text = String::from("# 此文件继承下层配置。取消对应表头和配置项的注释即可覆盖。\n\n");
    for line in template.lines() {
        if !line.is_empty() && !line.trim_start().starts_with('#') {
            text.push_str("# ");
        }
        text.push_str(line);
        text.push('\n');
    }
    text
}
