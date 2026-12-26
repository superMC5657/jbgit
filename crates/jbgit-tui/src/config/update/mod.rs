mod comments;
mod merge;
mod newlines;
#[cfg(test)]
mod tests;

use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

use super::{BUILTIN_CONFIG_TEMPLATES, ConfigProblem};

pub use merge::merge_toml_template;

/// Result of merging a single TOML template into existing TOML source text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeOutcome {
    pub content: String,
    pub added_fields: usize,
}

/// Outcome for an existing standard configuration file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigFileUpdateStatus {
    /// Missing fields/comments were merged in; original content was backed up first.
    Updated {
        added_fields: usize,
        backup_path: PathBuf,
    },
    /// Existing file already contains every field from the template; left untouched.
    UpToDate,
    /// File does not exist in the config directory; not created.
    Missing,
    /// File exists but could not be decoded as UTF-8 or parsed as valid TOML; left untouched.
    SkippedInvalid { error: String },
    /// File exists but is not a regular file or failed a read/backup/write I/O operation.
    SkippedIoError { error: String },
}

/// Per-file update report entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFileUpdateEntry {
    pub relative_path: &'static str,
    pub path: PathBuf,
    pub status: ConfigFileUpdateStatus,
}

/// Summary report returned by [`update_config_in_dir`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigUpdateReport {
    pub dir: PathBuf,
    pub entries: Vec<ConfigFileUpdateEntry>,
}

impl ConfigUpdateReport {
    pub fn updated_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.status, ConfigFileUpdateStatus::Updated { .. }))
            .count()
    }

    pub fn up_to_date_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.status, ConfigFileUpdateStatus::UpToDate))
            .count()
    }

    pub fn skipped_invalid_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.status, ConfigFileUpdateStatus::SkippedInvalid { .. }))
            .count()
    }

    pub fn skipped_io_error_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.status, ConfigFileUpdateStatus::SkippedIoError { .. }))
            .count()
    }

    pub fn skipped_count(&self) -> usize {
        self.skipped_invalid_count() + self.skipped_io_error_count()
    }

    pub fn missing_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.status, ConfigFileUpdateStatus::Missing))
            .count()
    }

    pub fn existing_count(&self) -> usize {
        self.entries.len() - self.missing_count()
    }

    pub fn has_errors(&self) -> bool {
        self.skipped_count() > 0
    }
}

/// Constructs `<path>.bak` without replacing an existing extension (e.g. `jbgit.toml` -> `jbgit.toml.bak`).
pub fn backup_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".bak");
    PathBuf::from(os)
}

/// Updates all existing built-in configuration files in `dir` by merging newly added
/// template fields and comments without overwriting existing values or comments.
///
/// - Only existing files matching [`BUILTIN_CONFIG_TEMPLATES`] are inspected.
/// - Files that cannot be read or parsed as valid TOML are skipped and reported.
/// - Files that already contain all template fields are left untouched (no `.bak` written).
/// - Before modifying any file, its exact original bytes are written to `<file>.bak`.
pub fn update_config_in_dir(dir: &Path) -> ConfigUpdateReport {
    let mut entries = Vec::with_capacity(BUILTIN_CONFIG_TEMPLATES.len());
    let messages = std::cell::LazyCell::new(|| crate::i18n::I18n::load("en-US", None));

    for &(relative_path, template) in &BUILTIN_CONFIG_TEMPLATES {
        let path = dir.join(relative_path);
        let status = update_existing(&path, Some(template)).unwrap_or_else(|err| match err {
            invalid @ (ConfigProblem::Invalid(_)
            | ConfigProblem::InvalidColor(_)
            | ConfigProblem::InvalidBinding(_)) => ConfigFileUpdateStatus::SkippedInvalid {
                error: invalid.localized(&messages),
            },
            other => ConfigFileUpdateStatus::SkippedIoError {
                error: other.localized(&messages),
            },
        });
        entries.push(ConfigFileUpdateEntry {
            relative_path,
            path,
            status,
        });
    }

    ConfigUpdateReport {
        dir: dir.to_path_buf(),
        entries,
    }
}

/// A sparse override inherits omitted fields and therefore only needs validation.
pub(super) fn update_existing(
    path: &Path,
    template: Option<&str>,
) -> Result<ConfigFileUpdateStatus, ConfigProblem> {
    use ConfigFileUpdateStatus::*;
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => return Err(ConfigProblem::NotRegular),
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Missing),
        Err(err) => return Err(err.into()),
    };
    let bytes = fs::read(path)?;
    let text =
        std::str::from_utf8(&bytes).map_err(|err| ConfigProblem::Invalid(err.to_string()))?;
    if Some(text) == template {
        return Ok(UpToDate);
    }
    // Validate even inactive presets; a valid TOML document can have invalid field types.
    validate(path, text)?;
    let Some(template) = template else {
        return Ok(UpToDate);
    };
    let merged = merge_toml_template(text, template).map_err(ConfigProblem::Invalid)?;
    if merged.added_fields == 0 || merged.content == text {
        return Ok(UpToDate);
    }
    if meta.permissions().readonly() {
        return Err(io::Error::from(ErrorKind::PermissionDenied).into());
    }
    // Only migrations need a lock. A separate file remains stable across renames.
    let lock_path = path.with_file_name(".jbgit-config.lock");
    if fs::symlink_metadata(&lock_path).is_ok_and(|m| !m.is_file()) {
        return Err(ConfigProblem::InvalidLock);
    }
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)?;
    // Wait for the previous publisher to finish, then compare the actual bytes.
    // The operating system releases this lock even on process termination.
    lock.lock()?;
    let current = fs::read(path)?;
    if current == merged.content.as_bytes() {
        return Ok(UpToDate);
    }
    if current != bytes || !fs::symlink_metadata(path)?.is_file() {
        return Err(ConfigProblem::Changed);
    }
    fs::File::options().write(true).open(path)?;
    let staged = stage(path, merged.content.as_bytes())?;
    staged.as_file().set_permissions(meta.permissions())?;
    let backup_path = backup_path_for(path);
    replace_with_backup(&backup_path, &bytes, || {
        staged.persist(path).map(drop).map_err(|err| err.error)
    })?;
    Ok(Updated {
        added_fields: merged.added_fields,
        backup_path,
    })
}

fn validate(path: &Path, text: &str) -> Result<(), ConfigProblem> {
    let invalid = |err: toml::de::Error| ConfigProblem::Invalid(err.to_string());
    // Runtime overlays intentionally ignore individual invalid fields. Migrations
    // use the strict schema, whose serde defaults still accept partial files.
    if path.file_name().is_some_and(|name| name == "jbgit.toml") {
        toml::from_str::<super::JbgitConfig>(text).map_err(invalid)?;
    } else if path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "themes")
    {
        let theme = toml::from_str::<super::ThemeFlavorData>(text).map_err(invalid)?;
        // All leaves in the typed flavor schema are RGB colors. Project onto
        // that schema first so unknown user fields are never treated as colors.
        let colors =
            toml::Value::try_from(theme).map_err(|err| ConfigProblem::Invalid(err.to_string()))?;
        validate_colors(&colors)?;
    } else {
        let keymap = toml::from_str::<super::KeymapConfigOverlay>(text).map_err(invalid)?;
        if let Some(binding) = keymap.invalid_binding() {
            return Err(ConfigProblem::InvalidBinding(format!(
                "{:?} → {:?}",
                binding.on, binding.run
            )));
        }
    }
    Ok(())
}

fn validate_colors(value: &toml::Value) -> Result<(), ConfigProblem> {
    match value {
        toml::Value::String(color) if crate::theme::parse_hex_rgb(color).is_none() => {
            Err(ConfigProblem::InvalidColor(color.clone()))
        }
        toml::Value::Table(table) => table.values().try_for_each(validate_colors),
        toml::Value::Array(array) => array.iter().try_for_each(validate_colors),
        _ => Ok(()),
    }
}

/// Stage on the destination filesystem so readers only ever see complete files.
pub(crate) fn stage(path: &Path, bytes: &[u8]) -> io::Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    file.write_all(bytes)?;
    file.flush()?;
    Ok(file)
}

fn replace_with_backup(
    backup: &Path,
    original: &[u8],
    publish: impl FnOnce() -> io::Result<()>,
) -> Result<(), ConfigProblem> {
    let previous = match fs::symlink_metadata(backup) {
        Ok(meta) if meta.is_file() && !meta.permissions().readonly() => {
            let copy = stage(backup, &fs::read(backup)?)?;
            copy.as_file().set_permissions(meta.permissions())?;
            copy.as_file().set_modified(meta.modified()?)?;
            Some(copy)
        }
        Ok(_) => return Err(ConfigProblem::Backup(backup.to_owned())),
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => return Err(err.into()),
    };
    stage(backup, original)?
        .persist(backup)
        .map_err(|err| err.error)?;
    if let Err(err) = publish() {
        let rollback = match previous {
            Some(old) => old.persist(backup).map(drop).map_err(|e| e.error),
            None => fs::remove_file(backup),
        };
        if let Err(restore) = rollback {
            return Err(ConfigProblem::Rollback {
                publish: err,
                restore,
            });
        }
        return Err(err.into());
    }
    Ok(())
}
