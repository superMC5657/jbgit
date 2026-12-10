use toml_edit::{Decor, DocumentMut, Item, Table};

pub(super) struct CommentedTemplateField {
    keys: Vec<String>,
    /// Contiguous comment block normalized to `\n` without a trailing newline.
    block: String,
}

struct ExplicitTableSpan {
    pos: usize,
    path: Option<Vec<String>>,
    prefix: String,
}

/// Extracts the leading comment block for a key being inserted from a template.
///
/// - Drops any detached header comments (such as the file header on the first key of
///   `keymaps/*.toml`) that are separated from the key by a blank line.
/// - Preserves contiguous multi-line comments directly above the key (including section
///   divider comments like `# --- Commit 提交工作台 ---` when directly followed by the field comment).
/// - Preserves a single leading blank line when the template had one and the target table
///   already has preceding keys.
pub(super) fn clean_key_prefix(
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
pub(super) fn clean_table_prefix(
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

/// Collects detached commented-out optional field blocks (such as `# tree_speed_search = false`
/// at the end of `[keymap]` in `jbgit.default.toml`) keyed by their owning table path in
/// deterministic document order.
pub(super) fn collect_trailing_commented_fields(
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

pub(super) fn collect_table_trailing_gaps(doc: &DocumentMut) -> Vec<(Vec<String>, String)> {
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

/// Keeps comments that originally sat at the end of `last_path` (in `doc.trailing()`)
/// attached to `last_path` when new tables are appended after it during merging.
pub(super) fn relocate_doc_trailing_if_tables_appended(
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

pub(super) fn merge_trailing_commented_fields(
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

fn append_to_decor_suffix(decor: &mut Decor, block: &str) {
    let current = decor.suffix().and_then(|r| r.as_str()).unwrap_or("");
    let base = current.strip_suffix('\r').unwrap_or(current);
    decor.set_suffix(format!("{base}\n\n{block}"));
}
