use std::fs;
use std::io::{ErrorKind, Seek, Write};
use std::path::{Path, PathBuf};

use toml_edit::{ArrayOfTables, Decor, DocumentMut, InlineTable, Item, Key, Table, Value};

use super::BUILTIN_CONFIG_TEMPLATES;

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
            error: format!("failed to create backup {:?}: {err}", backup_path),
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

/// Merges fields and leading/inline comments present in `template` but missing from
/// `existing`, preserving all existing values, ordering, and comments untouched.
///
/// Returns an error string if `existing` (or `template`) is not valid TOML.
pub fn merge_toml_template(existing: &str, template: &str) -> Result<MergeOutcome, String> {
    let mut user_doc = existing
        .parse::<DocumentMut>()
        .map_err(|e| e.to_string().trim().to_string())?;
    let template_doc = template
        .parse::<DocumentMut>()
        .map_err(|e| format!("template error: {}", e.to_string().trim()))?;

    let use_crlf = existing.contains("\r\n");

    let had_existing_content = !existing.trim().is_empty();
    let had_top_level_values = has_direct_non_table_entries(user_doc.as_table());
    let mut next_table_pos = next_table_position(user_doc.as_table());
    let template_commented_fields = collect_trailing_commented_fields(&template_doc);
    let existing_trailing_gaps = collect_table_trailing_gaps(&user_doc);
    let orig_last_table_path = existing_trailing_gaps.last().map(|(p, _)| p.clone());
    let orig_doc_trailing = user_doc.trailing().as_str().unwrap_or("").to_string();

    let mut added_fields = merge_table(
        user_doc.as_table_mut(),
        template_doc.as_table(),
        true,
        had_existing_content,
        &mut next_table_pos,
    );

    if let Some(last_path) = orig_last_table_path.as_deref() {
        relocate_doc_trailing_if_tables_appended(&mut user_doc, last_path, &orig_doc_trailing);
    }

    added_fields += merge_trailing_commented_fields(
        &mut user_doc,
        &template_commented_fields,
        &existing_trailing_gaps,
    );

    if added_fields == 0 {
        return Ok(MergeOutcome {
            content: existing.to_string(),
            added_fields: 0,
        });
    }

    // If top-level value keys were added to a document that previously started directly
    // with a `[table]` header, ensure the first `[table]` header starts on a new line
    // separated cleanly from the newly inserted top-level keys.
    if !had_top_level_values && has_direct_non_table_entries(user_doc.as_table()) {
        ensure_first_table_separated(user_doc.as_table_mut());
    }

    let mut content = user_doc.to_string();
    if !content.ends_with('\n') {
        content.push('\n');
    }
    if use_crlf {
        content = convert_line_endings_to_crlf_outside_strings(&content);
    }

    // Sanity-check that our merged output is valid TOML before returning it.
    content
        .parse::<DocumentMut>()
        .map_err(|e| format!("merged TOML validation error: {e}"))?;

    Ok(MergeOutcome {
        content,
        added_fields,
    })
}

fn has_direct_non_table_entries(table: &Table) -> bool {
    table.iter().any(|(_, item)| matches!(item, Item::Value(_)))
}

fn next_table_position(table: &Table) -> usize {
    let mut max_pos: Option<usize> = None;
    collect_max_position(table, &mut max_pos);
    max_pos.map_or(0, |m| m.saturating_add(1))
}

fn collect_max_position(table: &Table, max_pos: &mut Option<usize>) {
    if let Some(pos) = table.position() {
        *max_pos = Some(max_pos.map_or(pos, |m| m.max(pos)));
    }
    for (_, item) in table.iter() {
        match item {
            Item::Table(sub) => collect_max_position(sub, max_pos),
            Item::ArrayOfTables(aot) => {
                for sub in aot.iter() {
                    collect_max_position(sub, max_pos);
                }
            }
            _ => {}
        }
    }
}

fn assign_table_monotonic_positions(tbl: &mut Table, next_pos: &mut usize) {
    tbl.set_position(*next_pos);
    *next_pos = next_pos.saturating_add(1);
    for (_, child) in tbl.iter_mut() {
        assign_monotonic_positions(child, next_pos);
    }
}

fn assign_monotonic_positions(item: &mut Item, next_pos: &mut usize) {
    match item {
        Item::Table(sub) => assign_table_monotonic_positions(sub, next_pos),
        Item::ArrayOfTables(aot) => {
            for sub in aot.iter_mut() {
                assign_table_monotonic_positions(sub, next_pos);
            }
        }
        _ => {}
    }
}

fn ensure_first_table_separated(root: &mut Table) {
    let mut first_key: Option<(usize, String)> = None;
    for (k, item) in root.iter() {
        if let Item::Table(sub) = item
            && !sub.is_dotted()
            && !sub.is_implicit()
        {
            let pos = sub.position().unwrap_or(usize::MAX);
            if first_key.as_ref().is_none_or(|(best, _)| pos < *best) {
                first_key = Some((pos, k.to_string()));
            }
        }
    }
    if let Some((_, key_name)) = first_key
        && let Some(Item::Table(sub)) = root.get_mut(&key_name)
    {
        let current = sub
            .decor()
            .prefix()
            .and_then(|r| r.as_str())
            .unwrap_or("")
            .to_string();
        if !current.starts_with('\n') && !current.starts_with("\r\n") {
            sub.decor_mut().set_prefix(format!("\n{current}"));
        }
    }
}

fn merge_table(
    user_table: &mut Table,
    template_table: &Table,
    is_root: bool,
    had_existing_content: bool,
    next_table_pos: &mut usize,
) -> usize {
    let mut added = 0;

    for (idx, (key_name, template_item)) in template_table.iter().enumerate() {
        let is_first_in_doc = is_root && idx == 0;
        let template_key = template_table
            .key(key_name)
            .cloned()
            .unwrap_or_else(|| Key::new(key_name));

        if let Some(existing_item) = user_table.get_mut(key_name) {
            match (existing_item, template_item) {
                (Item::Table(user_sub), Item::Table(tpl_sub)) => {
                    added += merge_table(user_sub, tpl_sub, false, true, next_table_pos);
                }
                (
                    Item::Value(Value::InlineTable(user_inline)),
                    Item::Value(Value::InlineTable(tpl_inline)),
                ) => {
                    added += merge_inline_from_inline(user_inline, tpl_inline);
                }
                (Item::Table(user_sub), Item::Value(Value::InlineTable(tpl_inline))) => {
                    added += merge_table_from_inline(user_sub, tpl_inline);
                }
                (Item::Value(Value::InlineTable(user_inline)), Item::Table(tpl_sub)) => {
                    added += merge_inline_from_table(user_inline, tpl_sub);
                }
                // Existing leaf value, array, array-of-tables, or type mismatch: preserve untouched.
                _ => {}
            }
            continue;
        }

        // Key is missing from `user_table`: clone and insert with cleaned comments/decor.
        let table_was_non_empty = if is_root {
            had_existing_content || !user_table.is_empty()
        } else {
            !user_table.is_empty()
        };

        match template_item {
            Item::Table(tpl_sub) => {
                let mut cloned_sub = tpl_sub.clone();
                let cleaned_prefix = clean_table_prefix(
                    cloned_sub.decor().prefix().and_then(|r| r.as_str()),
                    is_first_in_doc,
                    table_was_non_empty,
                );
                cloned_sub.decor_mut().set_prefix(cleaned_prefix);
                let mut cloned_item = Item::Table(cloned_sub);
                normalize_item_newlines(&mut cloned_item);
                assign_monotonic_positions(&mut cloned_item, next_table_pos);

                let mut clean_key = Key::new(key_name);
                clean_key.leaf_decor_mut().set_prefix("");
                clean_key.leaf_decor_mut().set_suffix("");

                let field_count = count_leaf_items(&cloned_item);
                user_table.insert_formatted(&clean_key, cloned_item);
                added += field_count;
            }
            Item::ArrayOfTables(tpl_aot) => {
                let mut cloned_aot: ArrayOfTables = tpl_aot.clone();
                if let Some(first_sub) = cloned_aot.iter_mut().next() {
                    let cleaned_prefix = clean_table_prefix(
                        first_sub.decor().prefix().and_then(|r| r.as_str()),
                        is_first_in_doc,
                        table_was_non_empty,
                    );
                    first_sub.decor_mut().set_prefix(cleaned_prefix);
                }
                let mut cloned_item = Item::ArrayOfTables(cloned_aot);
                normalize_item_newlines(&mut cloned_item);
                assign_monotonic_positions(&mut cloned_item, next_table_pos);

                let mut clean_key = Key::new(key_name);
                clean_key.leaf_decor_mut().set_prefix("");
                clean_key.leaf_decor_mut().set_suffix("");

                user_table.insert_formatted(&clean_key, cloned_item);
                added += 1;
            }
            Item::Value(tpl_val) => {
                // If we are inserting a direct value into an implicit parent table (e.g. user
                // had `[a.b]` without `[a]`), materialize the `[a]` header so the key belongs to `[a]`.
                if !is_root && user_table.is_implicit() && !user_table.is_dotted() {
                    user_table.set_implicit(false);
                }

                let mut cloned_key = template_key;
                let has_existing_values = has_direct_non_table_entries(user_table);
                let cleaned_prefix = clean_key_prefix(
                    cloned_key.leaf_decor().prefix().and_then(|r| r.as_str()),
                    is_first_in_doc,
                    has_existing_values,
                );
                cloned_key.leaf_decor_mut().set_prefix(cleaned_prefix);
                if cloned_key
                    .leaf_decor()
                    .suffix()
                    .and_then(|r| r.as_str())
                    .is_none()
                {
                    cloned_key.leaf_decor_mut().set_suffix(" ");
                }

                let mut cloned_item = Item::Value(tpl_val.clone());
                normalize_item_newlines(&mut cloned_item);

                user_table.insert_formatted(&cloned_key, cloned_item);
                added += 1;
            }
            Item::None => {}
        }
    }

    added
}

fn insert_inline_entry(user_inline: &mut InlineTable, key_name: &str, mut val: Value) {
    // Preserve trailing space inside `{ ... }` if the existing inline table uses it.
    let use_trailing_space = user_inline
        .iter()
        .last()
        .and_then(|(_, v)| v.decor().suffix().and_then(|r| r.as_str()))
        .is_some_and(|s| s.contains(' '));
    if use_trailing_space && let Some((_, last_val)) = user_inline.iter_mut().last() {
        last_val.decor_mut().set_suffix("");
    }
    val.decor_mut()
        .set_suffix(if use_trailing_space { " " } else { "" });

    let mut clean_key = Key::new(key_name);
    clean_key.leaf_decor_mut().set_prefix(" ");
    clean_key.leaf_decor_mut().set_suffix(" ");
    user_inline.insert_formatted(&clean_key, val);
}

fn merge_inline_from_inline(user_inline: &mut InlineTable, template_inline: &InlineTable) -> usize {
    let mut added = 0;

    for (key_name, tpl_val) in template_inline.iter() {
        if let Some(existing_val) = user_inline.get_mut(key_name) {
            if let (Value::InlineTable(user_nested), Value::InlineTable(tpl_nested)) =
                (existing_val, tpl_val)
            {
                added += merge_inline_from_inline(user_nested, tpl_nested);
            }
            continue;
        }

        let mut cloned_val = tpl_val.clone();
        sanitize_inline_value(&mut cloned_val);
        insert_inline_entry(user_inline, key_name, cloned_val);
        added += 1;
    }

    added
}

fn merge_table_from_inline(user_table: &mut Table, template_inline: &InlineTable) -> usize {
    let mut added = 0;

    for (key_name, tpl_val) in template_inline.iter() {
        if let Some(existing_item) = user_table.get_mut(key_name) {
            match (existing_item, tpl_val) {
                (Item::Table(user_sub), Value::InlineTable(tpl_nested)) => {
                    added += merge_table_from_inline(user_sub, tpl_nested);
                }
                (Item::Value(Value::InlineTable(user_nested)), Value::InlineTable(tpl_nested)) => {
                    added += merge_inline_from_inline(user_nested, tpl_nested);
                }
                _ => {}
            }
            continue;
        }

        if user_table.is_implicit() && !user_table.is_dotted() {
            user_table.set_implicit(false);
        }

        let mut clean_key = Key::new(key_name);
        clean_key.leaf_decor_mut().set_prefix("");
        clean_key.leaf_decor_mut().set_suffix(" ");

        let mut cloned_val = tpl_val.clone();
        cloned_val.decor_mut().set_prefix(" ");
        cloned_val.decor_mut().set_suffix("");
        let mut item = Item::Value(cloned_val);
        normalize_item_newlines(&mut item);

        user_table.insert_formatted(&clean_key, item);
        added += 1;
    }

    added
}

fn merge_inline_from_table(user_inline: &mut InlineTable, template_table: &Table) -> usize {
    let mut added = 0;

    for (key_name, tpl_item) in template_table.iter() {
        if let Some(existing_val) = user_inline.get_mut(key_name) {
            match (existing_val, tpl_item) {
                (Value::InlineTable(user_nested), Item::Table(tpl_sub)) => {
                    added += merge_inline_from_table(user_nested, tpl_sub);
                }
                (Value::InlineTable(user_nested), Item::Value(Value::InlineTable(tpl_nested))) => {
                    added += merge_inline_from_inline(user_nested, tpl_nested);
                }
                _ => {}
            }
            continue;
        }

        let val_to_insert = match tpl_item {
            Item::Value(v) => {
                let mut cloned = v.clone();
                sanitize_inline_value(&mut cloned);
                Some(cloned)
            }
            Item::Table(sub) => Some(Value::InlineTable(table_to_inline_table(sub))),
            _ => None,
        };

        if let Some(val) = val_to_insert {
            insert_inline_entry(user_inline, key_name, val);
            added += 1;
        }
    }

    added
}

fn table_to_inline_table(table: &Table) -> InlineTable {
    let mut inline = InlineTable::new();
    for (k, item) in table.iter() {
        let mut clean_key = Key::new(k);
        clean_key.leaf_decor_mut().set_prefix(" ");
        clean_key.leaf_decor_mut().set_suffix(" ");
        match item {
            Item::Value(v) => {
                let mut cloned = v.clone();
                sanitize_inline_value(&mut cloned);
                inline.insert_formatted(&clean_key, cloned);
            }
            Item::Table(sub) => {
                let mut sub_val = Value::InlineTable(table_to_inline_table(sub));
                sub_val.decor_mut().set_prefix(" ");
                sub_val.decor_mut().set_suffix("");
                inline.insert_formatted(&clean_key, sub_val);
            }
            _ => {}
        }
    }
    inline
}

/// Strips comments and newlines from a value that will live inside an inline table,
/// because TOML 1.0 forbids `#` comments and raw newlines inside `{ ... }`.
fn sanitize_inline_value(val: &mut Value) {
    val.decor_mut().set_prefix(" ");
    val.decor_mut().set_suffix("");
    match val {
        Value::Array(arr) => {
            arr.set_trailing("");
            arr.set_trailing_comma(false);
            for elem in arr.iter_mut() {
                sanitize_inline_value(elem);
            }
        }
        Value::InlineTable(tbl) => {
            tbl.set_preamble("");
            for (mut k, v) in tbl.iter_mut() {
                k.leaf_decor_mut().set_prefix(" ");
                k.leaf_decor_mut().set_suffix(" ");
                sanitize_inline_value(v);
            }
        }
        _ => {}
    }
}

fn count_leaf_items(item: &Item) -> usize {
    match item {
        Item::Table(sub) => {
            let sum: usize = sub.iter().map(|(_, child)| count_leaf_items(child)).sum();
            sum.max(1)
        }
        Item::Value(_) | Item::ArrayOfTables(_) => 1,
        Item::None => 0,
    }
}

/// Extracts the leading comment block for a key being inserted from a template.
///
/// - Drops any detached header comments (such as the file header on the first key of
///   `keymaps/*.toml`) that are separated from the key by a blank line.
/// - Preserves contiguous multi-line comments directly above the key (including section
///   divider comments like `# --- Commit 提交工作台 ---` when directly followed by the field comment).
/// - Preserves a single leading blank line when the template had one and the target table
///   already has preceding keys.
fn clean_key_prefix(
    raw_prefix: Option<&str>,
    is_first_in_doc: bool,
    target_has_preceding_values: bool,
) -> String {
    let raw = raw_prefix.unwrap_or("");
    let normalized = raw.replace("\r\n", "\n");
    let attached = extract_attached_comment_block(&normalized);

    let had_leading_blank =
        !is_first_in_doc && (normalized.starts_with('\n') || normalized.contains("\n\n"));

    let mut result = String::new();
    if target_has_preceding_values && had_leading_blank {
        result.push('\n');
    }
    if !attached.is_empty() {
        result.push_str(&attached);
    }
    result
}

/// Extracts the leading comment block for a `[table]` header being inserted from a template.
///
/// - On the first table of a template (e.g. `[general]` in `jbgit.toml`, `[palette]` in
///   `themes/*.toml`), drops the file-header comment when merging into a non-empty user file.
/// - On subsequent tables, keeps directly attached comments and section banners (e.g.
///   `# ═══...` before `[notification]`), while dropping detached commented-out keys that
///   belonged to the preceding table (e.g. `# tree_speed_search = false` before `[graph]`).
fn clean_table_prefix(
    raw_prefix: Option<&str>,
    is_first_in_doc: bool,
    target_is_non_empty: bool,
) -> String {
    let raw = raw_prefix.unwrap_or("");
    let normalized = raw.replace("\r\n", "\n");

    if is_first_in_doc {
        if !target_is_non_empty {
            return normalized;
        }
        let attached = extract_attached_comment_block(&normalized);
        return if attached.is_empty() {
            "\n".to_string()
        } else {
            format!("\n{attached}")
        };
    }

    let attached = extract_attached_comment_block(&normalized);
    if !attached.is_empty() {
        return if target_is_non_empty {
            format!("\n{attached}")
        } else {
            attached
        };
    }

    // Check for a detached comment block (separated by a blank line before `[table]`).
    if let Some(block) = extract_last_comment_block(&normalized)
        && !block_contains_commented_assignment(&block)
    {
        return if target_is_non_empty {
            format!("\n{block}\n")
        } else {
            format!("{block}\n")
        };
    }

    if target_is_non_empty {
        "\n".to_string()
    } else {
        String::new()
    }
}

/// Returns the contiguous comment lines immediately preceding an item (no blank line gap),
/// ending with `\n`, or an empty string if the line immediately before the item is blank.
fn extract_attached_comment_block(normalized_prefix: &str) -> String {
    if normalized_prefix.is_empty() {
        return String::new();
    }
    let trimmed_trailing_nl = normalized_prefix
        .strip_suffix('\n')
        .unwrap_or(normalized_prefix);
    let lines: Vec<&str> = trimmed_trailing_nl.split('\n').collect();
    if lines.last().is_none_or(|l| l.trim().is_empty()) {
        return String::new();
    }

    let mut start = lines.len();
    for (i, line) in lines.iter().enumerate().rev() {
        if line.trim_start().starts_with('#') {
            start = i;
        } else {
            break;
        }
    }
    if start == lines.len() {
        return String::new();
    }
    let mut out = lines[start..].join("\n");
    out.push('\n');
    out
}

/// Returns the last contiguous `#` comment block in `normalized_prefix` even if separated
/// from the item by trailing blank lines, ending with `\n`.
fn extract_last_comment_block(normalized_prefix: &str) -> Option<String> {
    let lines: Vec<&str> = normalized_prefix.split('\n').collect();
    let end = lines
        .iter()
        .rposition(|l| l.trim_start().starts_with('#'))?;
    let mut start = end;
    while start > 0 && lines[start - 1].trim_start().starts_with('#') {
        start -= 1;
    }
    let mut out = lines[start..=end].join("\n");
    out.push('\n');
    Some(out)
}

/// Extracts the key name from a commented-out TOML assignment line such as
/// `# tree_speed_search = false`, returning `None` for regular prose comments.
fn commented_assignment_key(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix('#')?.trim_start();
    let (lhs, rhs) = rest.split_once('=')?;
    let lhs = lhs.trim();
    if !lhs.is_empty()
        && !rhs.trim().is_empty()
        && lhs
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
    {
        Some(lhs)
    } else {
        None
    }
}

/// Detects lines like `# tree_speed_search = false` (a commented-out TOML key assignment)
/// that belong to the end of the preceding table rather than the next `[table]` header.
fn block_contains_commented_assignment(block: &str) -> bool {
    block
        .lines()
        .any(|line| commented_assignment_key(line).is_some())
}

struct CommentedTemplateField {
    keys: Vec<String>,
    /// Contiguous comment block normalized to `\n` without a trailing newline.
    block: String,
}

struct ExplicitTableSpan {
    pos: usize,
    path: Option<Vec<String>>,
    prefix: String,
}

fn collect_explicit_table_spans(
    table: &Table,
    path: &mut Vec<String>,
    out: &mut Vec<ExplicitTableSpan>,
) {
    for (k, item) in table.iter() {
        match item {
            Item::Table(sub) => {
                path.push(k.to_string());
                if !sub.is_dotted() && !sub.is_implicit() {
                    out.push(ExplicitTableSpan {
                        pos: sub.position().unwrap_or(usize::MAX),
                        path: Some(path.clone()),
                        prefix: sub
                            .decor()
                            .prefix()
                            .and_then(|r| r.as_str())
                            .unwrap_or("")
                            .to_string(),
                    });
                }
                collect_explicit_table_spans(sub, path, out);
                path.pop();
            }
            Item::ArrayOfTables(aot) => {
                for sub in aot.iter() {
                    out.push(ExplicitTableSpan {
                        pos: sub.position().unwrap_or(usize::MAX),
                        path: None,
                        prefix: sub
                            .decor()
                            .prefix()
                            .and_then(|r| r.as_str())
                            .unwrap_or("")
                            .to_string(),
                    });
                    path.push(k.to_string());
                    collect_explicit_table_spans(sub, path, out);
                    path.pop();
                }
            }
            _ => {}
        }
    }
}

fn extract_trailing_commented_fields_from_gap(
    raw_gap: &str,
    has_following_table: bool,
) -> Vec<CommentedTemplateField> {
    let normalized = raw_gap.replace("\r\n", "\n");
    let trimmed = normalized.strip_suffix('\n').unwrap_or(&normalized);
    let lines: Vec<&str> = trimmed.split('\n').collect();

    let mut result = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if !lines[i].trim_start().starts_with('#') {
            i += 1;
            continue;
        }
        let start = i;
        while i + 1 < lines.len() && lines[i + 1].trim_start().starts_with('#') {
            i += 1;
        }
        let end = i;
        i += 1;

        // A comment block directly attached (no blank line) to the following `[table]`
        // header belongs to that next table, not the preceding table.
        if has_following_table && end + 1 == lines.len() {
            continue;
        }

        let block_lines = &lines[start..=end];
        let keys: Vec<String> = block_lines
            .iter()
            .filter_map(|line| commented_assignment_key(line).map(str::to_string))
            .collect();
        if !keys.is_empty() {
            result.push(CommentedTemplateField {
                keys,
                block: block_lines.join("\n"),
            });
        }
    }
    result
}

/// Collects detached commented-out optional field blocks (such as `# tree_speed_search = false`
/// at the end of `[keymap]` in `jbgit.default.toml`) keyed by their owning table path in
/// deterministic document order.
fn collect_trailing_commented_fields(
    doc: &DocumentMut,
) -> Vec<(Vec<String>, Vec<CommentedTemplateField>)> {
    let mut spans = Vec::new();
    let mut path = Vec::new();
    collect_explicit_table_spans(doc.as_table(), &mut path, &mut spans);
    spans.sort_by_key(|s| s.pos);

    let mut out = Vec::new();
    for i in 0..spans.len() {
        let Some(table_path) = spans[i].path.clone() else {
            continue;
        };
        let (gap, has_following) = if i + 1 < spans.len() {
            (spans[i + 1].prefix.as_str(), true)
        } else {
            (doc.trailing().as_str().unwrap_or(""), false)
        };
        let fields = extract_trailing_commented_fields_from_gap(gap, has_following);
        if !fields.is_empty() {
            out.push((table_path, fields));
        }
    }
    out
}

fn find_explicit_table_mut<'a>(root: &'a mut Table, path: &[String]) -> Option<&'a mut Table> {
    let mut current = root;
    for segment in path {
        match current.get_mut(segment) {
            Some(Item::Table(sub)) => current = sub,
            _ => return None,
        }
    }
    if current.is_dotted() || current.is_implicit() {
        return None;
    }
    Some(current)
}

fn text_has_commented_key(text: &str, key: &str) -> bool {
    text.lines()
        .any(|line| commented_assignment_key(line) == Some(key))
}

fn table_has_commented_key(table: &Table, trailing_gap: &str, key: &str) -> bool {
    if text_has_commented_key(trailing_gap, key) {
        return true;
    }
    if table
        .decor()
        .suffix()
        .and_then(|r| r.as_str())
        .is_some_and(|s| text_has_commented_key(s, key))
    {
        return true;
    }
    for (k, item) in table.iter() {
        if let Some(key_ref) = table.key(k)
            && key_ref
                .leaf_decor()
                .prefix()
                .and_then(|r| r.as_str())
                .is_some_and(|s| text_has_commented_key(s, key))
        {
            return true;
        }
        if let Item::Value(val) = item
            && val
                .decor()
                .suffix()
                .and_then(|r| r.as_str())
                .is_some_and(|s| text_has_commented_key(s, key))
        {
            return true;
        }
    }
    false
}

fn with_last_entry_decor_mut(table: &mut Table, f: impl FnOnce(&mut Decor)) {
    let last_val_key = table
        .iter()
        .filter(|&(_, item)| matches!(item, Item::Value(_)))
        .map(|(k, _)| k.to_string())
        .last();
    if let Some(key) = last_val_key
        && let Some(Item::Value(val)) = table.get_mut(&key)
    {
        f(val.decor_mut());
    } else {
        f(table.decor_mut());
    }
}

/// Keeps comments that originally sat at the end of `last_path` (in `doc.trailing()`)
/// attached to `last_path` when new tables are appended after it during merging.
fn relocate_doc_trailing_if_tables_appended(
    user_doc: &mut DocumentMut,
    last_path: &[String],
    orig_doc_trailing: &str,
) {
    if orig_doc_trailing.trim().is_empty() {
        return;
    }
    let post_gaps = collect_table_trailing_gaps(user_doc);
    let appended_after_last = post_gaps
        .last()
        .is_some_and(|(p, _)| p.as_slice() != last_path);
    if !appended_after_last {
        return;
    }
    let normalized_trailing = orig_doc_trailing.replace("\r\n", "\n");
    let trimmed_end = normalized_trailing.trim_end_matches('\n');
    if trimmed_end.trim().is_empty() {
        return;
    }
    let relocated =
        if let Some(last_table) = find_explicit_table_mut(user_doc.as_table_mut(), last_path) {
            with_last_entry_decor_mut(last_table, |decor| {
                let current = decor.suffix().and_then(|r| r.as_str()).unwrap_or("");
                let base = current.strip_suffix('\r').unwrap_or(current);
                let sep = if trimmed_end.starts_with('\n') {
                    ""
                } else {
                    "\n"
                };
                decor.set_suffix(format!("{base}{sep}{trimmed_end}"));
            });
            true
        } else {
            false
        };
    if relocated {
        user_doc.set_trailing("");
    }
}

fn append_to_decor_suffix(decor: &mut Decor, block: &str) {
    let current = decor.suffix().and_then(|r| r.as_str()).unwrap_or("");
    let base = current.strip_suffix('\r').unwrap_or(current);
    decor.set_suffix(format!("{base}\n\n{block}"));
}

fn collect_table_trailing_gaps(doc: &DocumentMut) -> Vec<(Vec<String>, String)> {
    let mut spans = Vec::new();
    let mut path = Vec::new();
    collect_explicit_table_spans(doc.as_table(), &mut path, &mut spans);
    spans.sort_by_key(|s| s.pos);
    let doc_trailing = doc.trailing().as_str().unwrap_or("");

    let mut gaps = Vec::with_capacity(spans.len());
    for i in 0..spans.len() {
        let Some(table_path) = spans[i].path.clone() else {
            continue;
        };
        let gap = if i + 1 < spans.len() {
            spans[i + 1].prefix.clone()
        } else {
            doc_trailing.to_string()
        };
        gaps.push((table_path, gap));
    }
    gaps
}

fn merge_trailing_commented_fields(
    user_doc: &mut DocumentMut,
    template_fields: &[(Vec<String>, Vec<CommentedTemplateField>)],
    existing_trailing_gaps: &[(Vec<String>, String)],
) -> usize {
    if template_fields.is_empty() {
        return 0;
    }

    let mut added = 0;
    for (table_path, fields) in template_fields {
        let trailing_gap = existing_trailing_gaps
            .iter()
            .find(|(p, _)| p == table_path)
            .map(|(_, g)| g.as_str())
            .unwrap_or("");

        let Some(user_table) = find_explicit_table_mut(user_doc.as_table_mut(), table_path) else {
            continue;
        };

        for field in fields {
            let already_present = field.keys.iter().any(|key| {
                user_table.contains_key(key)
                    || table_has_commented_key(user_table, trailing_gap, key)
            });
            if already_present {
                continue;
            }

            with_last_entry_decor_mut(user_table, |decor| {
                append_to_decor_suffix(decor, &field.block);
            });
            added += 1;
        }
    }

    added
}

/// Converts LF line endings to CRLF across TOML structure and comments while leaving
/// string literals (especially multiline `"""..."""` / `'''...'''` with embedded `\n`)
/// untouched so existing string values are never silently mutated.
fn convert_line_endings_to_crlf_outside_strings(toml_src: &str) -> String {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum State {
        Normal,
        Comment,
        BasicString,
        LiteralString,
        MultilineBasicString,
        MultilineLiteralString,
    }

    let bytes = toml_src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + len / 16);
    let mut state = State::Normal;
    let mut i = 0;

    let push_next_char = |out: &mut String, idx: &mut usize| {
        if let Some(ch) = toml_src.get(*idx..).and_then(|s| s.chars().next()) {
            out.push(ch);
            *idx += ch.len_utf8();
        } else {
            *idx = len;
        }
    };

    while i < len {
        match state {
            State::Normal => match bytes[i] {
                b'#' => {
                    out.push('#');
                    state = State::Comment;
                    i += 1;
                }
                b'"' => {
                    if bytes.get(i..i + 3) == Some(b"\"\"\"") {
                        out.push_str("\"\"\"");
                        state = State::MultilineBasicString;
                        i += 3;
                    } else {
                        out.push('"');
                        state = State::BasicString;
                        i += 1;
                    }
                }
                b'\'' => {
                    if bytes.get(i..i + 3) == Some(b"'''") {
                        out.push_str("'''");
                        state = State::MultilineLiteralString;
                        i += 3;
                    } else {
                        out.push('\'');
                        state = State::LiteralString;
                        i += 1;
                    }
                }
                b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                    out.push_str("\r\n");
                    i += 2;
                }
                b'\n' => {
                    out.push_str("\r\n");
                    i += 1;
                }
                _ => push_next_char(&mut out, &mut i),
            },
            State::Comment => match bytes[i] {
                b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                    out.push_str("\r\n");
                    state = State::Normal;
                    i += 2;
                }
                b'\n' => {
                    out.push_str("\r\n");
                    state = State::Normal;
                    i += 1;
                }
                _ => push_next_char(&mut out, &mut i),
            },
            State::BasicString => match bytes[i] {
                b'\\' => {
                    out.push('\\');
                    i += 1;
                    push_next_char(&mut out, &mut i);
                }
                b'"' => {
                    out.push('"');
                    state = State::Normal;
                    i += 1;
                }
                _ => push_next_char(&mut out, &mut i),
            },
            State::LiteralString => match bytes[i] {
                b'\'' => {
                    out.push('\'');
                    state = State::Normal;
                    i += 1;
                }
                _ => push_next_char(&mut out, &mut i),
            },
            State::MultilineBasicString => match bytes[i] {
                b'\\' => {
                    out.push('\\');
                    i += 1;
                    push_next_char(&mut out, &mut i);
                }
                b'"' if bytes.get(i..i + 3) == Some(b"\"\"\"") => {
                    let mut run = 3;
                    while run < 5 && bytes.get(i + run) == Some(&b'"') {
                        run += 1;
                    }
                    if let Some(quotes) = toml_src.get(i..i + run) {
                        out.push_str(quotes);
                    }
                    state = State::Normal;
                    i += run;
                }
                _ => push_next_char(&mut out, &mut i),
            },
            State::MultilineLiteralString => match bytes[i] {
                b'\'' if bytes.get(i..i + 3) == Some(b"'''") => {
                    let mut run = 3;
                    while run < 5 && bytes.get(i + run) == Some(&b'\'') {
                        run += 1;
                    }
                    if let Some(quotes) = toml_src.get(i..i + run) {
                        out.push_str(quotes);
                    }
                    state = State::Normal;
                    i += run;
                }
                _ => push_next_char(&mut out, &mut i),
            },
        }
    }

    out
}

fn normalize_decor_newlines(decor: &mut Decor) {
    if let Some(p) = decor.prefix().and_then(|r| r.as_str()).map(str::to_string) {
        let converted = p.replace("\r\n", "\n");
        if converted != p {
            decor.set_prefix(converted);
        }
    }
    if let Some(s) = decor.suffix().and_then(|r| r.as_str()).map(str::to_string) {
        let converted = s.replace("\r\n", "\n");
        if converted != s {
            decor.set_suffix(converted);
        }
    }
}

fn normalize_table_newlines(tbl: &mut Table) {
    normalize_decor_newlines(tbl.decor_mut());
    for (mut k, child) in tbl.iter_mut() {
        normalize_decor_newlines(k.leaf_decor_mut());
        normalize_decor_newlines(k.dotted_decor_mut());
        normalize_item_newlines(child);
    }
}

fn normalize_item_newlines(item: &mut Item) {
    match item {
        Item::Value(val) => normalize_value_newlines(val),
        Item::Table(tbl) => normalize_table_newlines(tbl),
        Item::ArrayOfTables(aot) => {
            for tbl in aot.iter_mut() {
                normalize_table_newlines(tbl);
            }
        }
        Item::None => {}
    }
}

fn normalize_value_newlines(val: &mut Value) {
    normalize_decor_newlines(val.decor_mut());
    if let Value::Array(arr) = val {
        if let Some(t) = arr.trailing().as_str().map(str::to_string) {
            let converted = t.replace("\r\n", "\n");
            if converted != t {
                arr.set_trailing(converted);
            }
        }
        for elem in arr.iter_mut() {
            normalize_value_newlines(elem);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        AppConfig, BUILTIN_KEYMAP_DEFAULT_TOML, BUILTIN_KEYMAP_JETBRAINS_TOML,
        BUILTIN_KEYMAP_VIM_TOML, BUILTIN_THEME_DARCULA_TOML, DEFAULT_JBGIT_TOML, JbgitConfig,
        KeymapConfigOverlay, ThemeFlavorData,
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
}
