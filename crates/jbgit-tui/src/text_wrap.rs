//! Shared soft wrapping. Offsets are UTF-8 byte offsets in the logical line.
use std::ops::Range;
use unicode_linebreak::linebreaks;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const TEXT_TAB_SIZE: usize = 4;

struct Layout<F> {
    width: usize,
    row: usize,
    used: usize,
    logical: usize,
    pending_wrap: bool,
    emit: F,
}

impl<F: FnMut(usize, usize, &str)> Layout<F> {
    #[inline]
    fn fit(&mut self, cells: usize) {
        if self.pending_wrap || (self.used > 0 && cells > self.width.saturating_sub(self.used)) {
            self.row += 1;
            self.used = 0;
            self.pending_wrap = false;
        }
    }

    /// Only an individual word wider than a full row needs hard breaks.
    fn word(&mut self, start: usize, word: &str, cells: usize) {
        self.fit(cells);
        if cells <= self.width {
            (self.emit)(self.row, start, word);
            self.used += cells;
        } else if word.is_ascii() {
            for (i, bytes) in word.as_bytes().chunks(self.width).enumerate() {
                self.fit(bytes.len());
                let offset = i * self.width;
                (self.emit)(
                    self.row,
                    start + offset,
                    &word[offset..offset + bytes.len()],
                );
                self.used += bytes.len();
            }
        } else {
            for (i, glyph) in word.grapheme_indices(true) {
                let w = glyph.width();
                self.fit(w);
                (self.emit)(self.row, start + i, glyph);
                self.used += w;
            }
        }
    }

    /// Unicode line-break opportunities can group e.g. "(hello)" into one
    /// unit. If that unit is too wide, try punctuation before hard breaks.
    #[inline]
    fn token(&mut self, start: usize, token: &str, ascii: bool) {
        let cells = if ascii { token.len() } else { token.width() };
        self.logical += cells;
        if cells <= self.width {
            self.word(start, token, cells);
            return;
        }
        let mut from = 0;
        let mut punct = |i: usize, len: usize| {
            if from < i {
                let s = &token[from..i];
                self.word(start + from, s, if ascii { s.len() } else { s.width() });
            }
            let s = &token[i..i + len];
            self.word(start + i, s, if ascii { 1 } else { s.width() });
            from = i + len;
        };
        if ascii {
            for (i, b) in token.bytes().enumerate() {
                let apostrophe = b == b'\''
                    && i > 0
                    && i + 1 < token.len()
                    && token.as_bytes()[i - 1].is_ascii_alphanumeric()
                    && token.as_bytes()[i + 1].is_ascii_alphanumeric();
                if b.is_ascii_punctuation() && b != b'_' && !apostrophe {
                    punct(i, 1);
                }
            }
        } else {
            let mut prev_alnum = false;
            for (i, glyph) in token.grapheme_indices(true) {
                let ch = glyph.chars().next().unwrap();
                let alnum = ch.is_alphanumeric();
                let apostrophe = matches!(ch, '\'' | '’')
                    && prev_alnum
                    && token[i + glyph.len()..]
                        .chars()
                        .next()
                        .is_some_and(char::is_alphanumeric);
                if !alnum && ch != '_' && !apostrophe {
                    punct(i, glyph.len());
                }
                prev_alnum = alnum;
            }
        }
        if from < token.len() {
            let s = &token[from..];
            self.word(start + from, s, if ascii { s.len() } else { s.width() });
        }
    }

    #[inline]
    fn spaces(&mut self, start: usize, spaces: &str, separator: bool) {
        self.logical += spaces.len();
        // Preserve indentation and trailing whitespace. Only inter-word
        // spaces extending beyond the margin are hidden.
        if separator {
            let take = spaces.len().min(self.width.saturating_sub(self.used));
            if take > 0 {
                (self.emit)(self.row, start, &spaces[..take]);
                self.used += take;
            }
            if take < spaces.len() {
                self.pending_wrap = true;
            }
            return;
        }
        let mut offset = 0;
        while offset < spaces.len() {
            self.fit(1);
            let end = spaces
                .len()
                .min(offset.saturating_add(self.width - self.used));
            (self.emit)(self.row, start + offset, &spaces[offset..end]);
            self.used += end - offset;
            offset = end;
        }
    }

    fn part(&mut self, base: usize, part: &str) {
        if part.is_ascii() {
            // Avoid Unicode segmentation and per-character width lookups in
            // the common case, including when only measuring Diff heights.
            let bytes = part.as_bytes();
            if bytes.len() <= self.width.saturating_sub(self.used) {
                if !part.is_empty() {
                    self.logical += bytes.len();
                    self.word(base, part, bytes.len());
                }
                return;
            }
            let mut i = 0;
            while i < bytes.len() {
                let start = i;
                while i < bytes.len() && bytes[i] != b' ' {
                    i += 1;
                }
                if start < i {
                    self.token(base + start, &part[start..i], true);
                }
                let end = i;
                while i < bytes.len() && bytes[i] == b' ' {
                    i += 1;
                }
                if end < i {
                    self.spaces(base + end, &part[end..i], end > 0 && i < bytes.len());
                }
            }
        } else {
            let mut start = 0;
            for (end, _) in linebreaks(part) {
                let chunk = &part[start..end];
                let token = chunk.trim_end_matches(' ');
                if !token.is_empty() {
                    self.token(base + start, token, token.is_ascii());
                }
                let space = start + token.len();
                if space < end {
                    self.spaces(
                        base + space,
                        &part[space..end],
                        space > 0 && end < part.len(),
                    );
                }
                start = end;
            }
        }
    }
}

/// A no-op visitor counts rows without constructing any rendered strings.
/// Tab stops use the original line's columns even after wrapping.
pub(crate) fn wrap_line(
    text: &str,
    width: usize,
    tab_size: usize,
    mut emit: impl FnMut(usize, usize, &str),
) -> usize {
    let width = width.max(1);
    if text.len() <= width && !text.contains('\t') {
        emit(0, 0, text);
        return 1;
    }
    // Uniform runs need neither boundary discovery nor per-glyph width
    // lookups. Basic Han ideographs use three UTF-8 bytes and two cells.
    let uniform =
        if text.len() > width && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            Some(width)
        } else if !text.is_ascii() && text.chars().all(|ch| matches!(ch, '\u{4e00}'..='\u{9fff}')) {
            Some((width / 2).max(1).min(text.len() / 3) * 3)
        } else {
            None
        };
    if let Some(per_row) = uniform {
        for (i, start) in (0..text.len()).step_by(per_row).enumerate() {
            emit(i, start, &text[start..(start + per_row).min(text.len())]);
        }
        return text.len().div_ceil(per_row);
    }
    let mut layout = Layout {
        width,
        row: 0,
        used: 0,
        logical: 0,
        pending_wrap: false,
        emit,
    };
    let tab = tab_size.clamp(1, 16);
    let mut base = 0;
    for part in text.split('\t') {
        if base > 0 {
            let spaces = tab - layout.logical % tab;
            layout.logical += spaces;
            for _ in 0..spaces {
                layout.fit(1);
                (layout.emit)(layout.row, base - 1, " ");
                layout.used += 1;
            }
        }
        layout.part(base, part);
        base += part.len() + 1;
    }
    layout.row + 1
}

/// Both cells of a wide glyph resolve to its start. At the end of a
/// continued row, padding belongs to its last glyph rather than the next row.
pub(crate) fn glyph_at(text: &str, col: usize, continued: bool) -> Range<usize> {
    let mut cells = 0;
    let mut last = text.len()..text.len();
    for (byte, glyph) in text.grapheme_indices(true) {
        let w = glyph.width();
        if w > 0 {
            last = byte..byte + glyph.len();
            cells += w;
            if cells > col {
                return last;
            }
        }
    }
    if continued {
        last
    } else {
        text.len()..text.len()
    }
}

pub(crate) fn previous_col(text: &str, col: usize) -> usize {
    let byte = text.char_indices().nth(col).map_or(text.len(), |(b, _)| b);
    let len = text[..byte]
        .graphemes(true)
        .next_back()
        .map_or(0, |g| g.chars().count());
    col.saturating_sub(len)
}

pub(crate) fn next_col(text: &str, col: usize) -> usize {
    let byte = text.char_indices().nth(col).map_or(text.len(), |(b, _)| b);
    col + text[byte..]
        .graphemes(true)
        .next()
        .map_or(0, |g| g.chars().count())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditorRow {
    pub logical_line: usize,
    pub char_start: usize,
    pub text: String,
    /// Byte offset of the caret within the rendered row.
    pub cursor: Option<usize>,
    pub start: usize,
    // Byte ranges of tab expansions in rendered text. Empty for most rows.
    tabs: Vec<Range<usize>>,
}

impl EditorRow {
    pub fn display_byte(&self, source: usize) -> usize {
        let mut byte = source.saturating_sub(self.start);
        for tab in &self.tabs {
            if byte <= tab.start {
                break;
            }
            byte += tab.len() - 1;
        }
        byte.min(self.text.len())
    }

    pub fn source_byte(&self, byte: usize) -> usize {
        let mut source = self.start + byte;
        for tab in &self.tabs {
            if byte <= tab.start {
                break;
            }
            source -= if byte < tab.end {
                byte - tab.start
            } else {
                tab.len() - 1
            };
        }
        source
    }

    pub fn char_at(&self, line: &str, col: usize, next: Option<&Self>) -> usize {
        let continued = next.is_some_and(|n| {
            n.logical_line == self.logical_line && n.start == self.source_byte(self.text.len())
        });
        let glyph = glyph_at(&self.text, col, continued);
        let end = self.source_byte(glyph.start);
        self.char_start + line[self.start..end].chars().count()
    }
}

pub(crate) fn editor_rows(
    line: &str,
    width: usize,
    cursor_col: Option<usize>,
) -> impl Iterator<Item = EditorRow> {
    let mut rows = Vec::new();
    let mut prev = 0;
    let mut char_start = 0;
    let mut previous_tab = None;
    wrap_line(line, width, TEXT_TAB_SIZE, |i, offset, part| {
        if i == rows.len() {
            char_start += line[prev..offset].chars().count();
            prev = offset;
            rows.push(EditorRow {
                logical_line: 0,
                char_start,
                text: String::new(),
                cursor: None,
                start: offset,
                tabs: Vec::new(),
            });
        }
        let row = &mut rows[i];
        if line.as_bytes().get(offset) == Some(&b'\t') {
            let byte = row.text.len();
            if let Some(last) = row.tabs.last_mut()
                && previous_tab == Some((i, offset))
            {
                last.end += 1;
            } else {
                row.tabs.push(byte..byte + 1);
                previous_tab = Some((i, offset));
            }
        }
        row.text.push_str(part);
    });
    if let Some(col) = cursor_col {
        let byte = line.char_indices().nth(col).map_or(line.len(), |(b, _)| b);
        let mut i = rows.partition_point(|r| r.start <= byte) - 1;
        // A tab can span rows. Its leading edge is the insertion point.
        while i > 0
            && rows[i].start == byte
            && rows[i - 1].source_byte(rows[i - 1].text.len()) > byte
        {
            i -= 1;
        }
        let row = &mut rows[i];
        row.cursor = Some(row.display_byte(byte));
    }
    rows.into_iter()
}

pub(crate) fn display_rows(line: &str, width: usize) -> impl Iterator<Item = EditorRow> {
    editor_rows(line.trim_end(), width, None).map(|mut row| {
        row.text.truncate(row.text.trim_end().len());
        row
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::wrap_text;

    #[test]
    fn word_wrap_breaks_oversized_phrases_before_splitting_words() {
        for (input, expected) in [
            ("abc,hello", vec!["abc,", "hello"]),
            ("fix:foo", vec!["fix:", "foo"]),
            ("(hello)", vec!["(", "hello", ")"]),
            ("'hello'", vec!["'", "hello", "'"]),
            ("foo=hello;", vec!["foo=", "hello", ";"]),
            ("x=école", vec!["x=", "école"]),
            ("hello  world", vec!["hello", "world"]),
            ("hello   abc", vec!["hello", "abc"]),
            ("  hi", vec!["  hi"]),
            ("a  bc", vec!["a  bc"]),
        ] {
            assert_eq!(wrap_text(input, 5), expected, "{input}");
        }
    }

    #[test]
    fn word_wrap_tabs_use_logical_stops_and_fit_the_viewport() {
        assert_eq!(wrap_text("a\tbc", 3), ["a", " bc"]);
        assert_eq!(wrap_text("ab\tcd", 6), ["ab  cd"]);
        assert_eq!(wrap_text("中文文本", 5), ["中文", "文本"]);
        let before: Vec<_> = editor_rows("a\tbc", 3, Some(1)).collect();
        assert_eq!(before[0].cursor, Some(1));
        let after: Vec<_> = editor_rows("a\tbc", 3, Some(2)).collect();
        assert_eq!(after[1].cursor, Some(1));
        assert_eq!(after[1].char_at("a\tbc", 1, None), 2);
        for width in 1..10 {
            let s = "a\tbc\t中 hello  world";
            for col in 0..=s.chars().count() {
                let rows: Vec<_> = editor_rows(s, width, Some(col)).collect();
                assert_eq!(rows.iter().filter(|r| r.cursor.is_some()).count(), 1);
                for r in rows {
                    assert!(r.text.width() <= width.max(2));
                    assert!(!r.text.contains('\t'));
                    if let Some(b) = r.cursor {
                        assert!(r.text.is_char_boundary(b));
                    }
                }
            }
        }
    }

    #[test]
    fn word_wrap_fits_whole_words_and_preserves_explicit_lines() {
        assert_eq!(
            wrap_text("a bcd ef\n\nhello world\n", 5),
            ["a bcd", "ef", "", "hello", "world", ""]
        );
        assert_eq!(wrap_text("修复hello世界", 6), ["修复", "hello", "世界"]);
        assert_eq!(wrap_text("x foo_bar", 7), ["x", "foo_bar"]);
        assert_eq!(wrap_text("x can't", 5), ["x", "can't"]);
    }

    #[test]
    fn word_wrap_breaks_oversize_tokens_at_grapheme_boundaries() {
        assert_eq!(wrap_text("abcde\u{301}f", 3), ["abc", "de\u{301}f"]);
        assert_eq!(wrap_text("a\u{301}b中", 0), ["a\u{301}", "b", "中"]);
        assert_eq!(wrap_text("👩‍💻word", 2), ["👩‍💻", "wo", "rd"]);
    }

    #[test]
    fn word_wrap_tracks_source_columns_across_exact_fits() {
        let line = "hello world";
        for col in 0..=line.len() {
            let rows: Vec<_> = editor_rows(line, 5, Some(col)).collect();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].text, "hello");
            assert_eq!(rows[1].text, "world");
            assert_eq!(rows[1].char_start, 6);
            let cursors: Vec<_> = rows
                .iter()
                .enumerate()
                .filter_map(|(i, row)| row.cursor.map(|b| (i, b)))
                .collect();
            assert_eq!(cursors, [if col < 6 { (0, col) } else { (1, col - 6) }]);
        }
    }

    #[test]
    fn word_wrap_splits_non_ascii_quoted_words_only_around_outer_quotes() {
        assert_eq!(wrap_text("('hello')", 5), ["('", "hello", "')"]);
        assert_eq!(wrap_text("('école')", 5), ["('", "école", "')"]);
        assert_eq!(wrap_text("['école']", 5), ["['", "école", "']"]);
        assert_eq!(wrap_text("(’école’)", 5), ["(’", "école", "’)"]);
        assert_eq!(wrap_text("('l’école')", 7), ["('", "l’école", "')"]);
        assert_eq!(wrap_text("(e\u{0301}'s)", 3), ["(", "e\u{0301}'s", ")"]);
    }

    #[test]
    fn word_wrap_forces_new_row_after_collapsed_space_before_zero_width_glyph() {
        let rows: Vec<_> = editor_rows("hello \u{0301}", 5, Some(6)).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].text, "hello");
        assert_eq!(rows[1].text, "\u{0301}");
        assert_eq!(rows[1].start, 6);
        assert_eq!(rows[1].char_start, 6);
        assert_eq!(rows[1].cursor, Some(0));

        for line in [
            "hello \u{0301}",
            "hello   \u{0301}",
            "hello \u{200d} world",
            "a\u{0301} \u{0301}",
        ] {
            for width in 1..=8 {
                for col in 0..=line.chars().count() {
                    let rows: Vec<_> = editor_rows(line, width, Some(col)).collect();
                    assert_eq!(rows.iter().filter(|r| r.cursor.is_some()).count(), 1);
                    for (idx, row) in rows.iter().enumerate() {
                        if let Some(b) = row.cursor {
                            assert!(row.text.is_char_boundary(b));
                            let _ = &row.text[..b];
                        }
                        for click_col in 0..=10 {
                            let c = row.char_at(line, click_col, rows.get(idx + 1));
                            assert!(c <= line.chars().count());
                        }
                    }
                }
            }
        }
    }
}
