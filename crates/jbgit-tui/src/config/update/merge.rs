use toml_edit::{ArrayOfTables, DocumentMut, InlineTable, Item, Key, Table, Value};

use super::MergeOutcome;
use super::comments::{
    clean_key_prefix, clean_table_prefix, collect_table_trailing_gaps,
    collect_trailing_commented_fields, merge_trailing_commented_fields,
    relocate_doc_trailing_if_tables_appended,
};
use super::newlines::{convert_line_endings_to_crlf_outside_strings, normalize_item_newlines};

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

    let added_fields = merge_table(
        user_doc.as_table_mut(),
        template_doc.as_table(),
        true,
        had_existing_content,
        &mut next_table_pos,
    );

    // Examples are documentation. Only real TOML keys justify writing a file.
    if added_fields == 0 {
        return Ok(MergeOutcome {
            content: existing.to_owned(),
            added_fields: 0,
        });
    }

    if let Some(last_path) = orig_last_table_path.as_deref() {
        relocate_doc_trailing_if_tables_appended(&mut user_doc, last_path, &orig_doc_trailing);
    }

    merge_trailing_commented_fields(
        &mut user_doc,
        &template_commented_fields,
        &existing_trailing_gaps,
    );

    // If top-level value keys were added to a document that previously started directly
    // with a `[table]` header, ensure the first `[table]` header starts on a new line
    // separated cleanly from the newly inserted top-level keys.
    if !had_top_level_values && has_direct_non_table_entries(user_doc.as_table()) {
        ensure_first_table_separated(user_doc.as_table_mut());
    }

    let mut content = user_doc.to_string();
    if existing.starts_with('\u{feff}') && !content.starts_with('\u{feff}') {
        content.insert(0, '\u{feff}');
    }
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
