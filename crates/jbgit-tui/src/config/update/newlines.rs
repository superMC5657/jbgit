use toml_edit::{Decor, Item, Table, Value};

/// Converts LF line endings to CRLF across TOML structure and comments while leaving
/// string literals (especially multiline `"""..."""` / `'''...'''` with embedded `\n`)
/// untouched so existing string values are never silently mutated.
pub(super) fn convert_line_endings_to_crlf_outside_strings(toml_src: &str) -> String {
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

pub(super) fn normalize_item_newlines(item: &mut Item) {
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
