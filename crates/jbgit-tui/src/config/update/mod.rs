mod comments;
mod merge;
mod newlines;
#[cfg(test)]
mod tests;

use std::fs;
use std::io::{ErrorKind, Seek, Write};
use std::path::{Path, PathBuf};

use super::BUILTIN_CONFIG_TEMPLATES;

pub use merge::merge_toml_template;

/// Result of merging a single TOML template into existing TOML source text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeOutcome {
    pub content: String,
    pub added_fields: usize,
}

/// Outcome for a single configuration file processed by `--update-config`.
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

    for &(relative_path, template) in &BUILTIN_CONFIG_TEMPLATES {
        let path = dir.join(relative_path);
        let status = update_single_file(&path, template);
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

fn update_single_file(path: &Path, template: &str) -> ConfigFileUpdateStatus {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            return ConfigFileUpdateStatus::SkippedIoError {
                error: "path exists but is not a regular file".to_string(),
            };
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return ConfigFileUpdateStatus::Missing;
        }
        Err(err) => {
            return ConfigFileUpdateStatus::SkippedIoError {
                error: err.to_string(),
            };
        }
    }

    let original_bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            return ConfigFileUpdateStatus::SkippedIoError {
                error: err.to_string(),
            };
        }
    };

    let existing = match String::from_utf8(original_bytes.clone()) {
        Ok(text) => text,
        Err(err) => {
            return ConfigFileUpdateStatus::SkippedInvalid {
                error: format!("invalid UTF-8: {err}"),
            };
        }
    };

    let outcome = match merge_toml_template(&existing, template) {
        Ok(outcome) => outcome,
        Err(error) => return ConfigFileUpdateStatus::SkippedInvalid { error },
    };

    if outcome.added_fields == 0 || outcome.content == existing {
        return ConfigFileUpdateStatus::UpToDate;
    }

    // Confirm the target file can be opened for writing (without truncating) before creating or
    // overwriting `.bak`, so read-only / unwritable targets produce no backup side effects.
    let mut target_file = match fs::OpenOptions::new().write(true).open(path) {
        Ok(file) => file,
        Err(err) => {
            return ConfigFileUpdateStatus::SkippedIoError {
                error: format!("failed to open file for writing: {err}"),
            };
        }
    };

    let backup_path = backup_path_for(path);
    let prev_backup = fs::read(&backup_path).ok();
    if let Err(err) = fs::write(&backup_path, &original_bytes) {
        return ConfigFileUpdateStatus::SkippedIoError {
            error: format!(
                "failed to create backup {}: {err}",
                crate::cli_path(&backup_path)
            ),
        };
    }

    let write_res = target_file
        .set_len(0)
        .and_then(|()| target_file.write_all(outcome.content.as_bytes()))
        .and_then(|()| target_file.flush());
    if let Err(err) = write_res {
        let _ = target_file.rewind().and_then(|()| {
            target_file
                .set_len(0)
                .and_then(|()| target_file.write_all(&original_bytes))
                .and_then(|()| target_file.flush())
        });
        match prev_backup {
            Some(bytes) => {
                let _ = fs::write(&backup_path, bytes);
            }
            None => {
                let _ = fs::remove_file(&backup_path);
            }
        }
        return ConfigFileUpdateStatus::SkippedIoError {
            error: format!("failed to write updated file: {err}"),
        };
    }

    ConfigFileUpdateStatus::Updated {
        added_fields: outcome.added_fields,
        backup_path,
    }
}
