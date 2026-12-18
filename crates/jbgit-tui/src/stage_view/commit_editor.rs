use unicode_width::UnicodeWidthChar;

use crate::app::ScrollViewport;

const MAX_EDITOR_UNDO: usize = 128;

#[derive(Debug, Clone)]
struct EditorSnapshot {
    lines: Vec<String>,
    cursor_line: usize,
    cursor_col: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedEditorLine {
    pub logical_line: usize,
    pub char_start: usize,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct CommitMessageEditor {
    pub lines: Vec<String>,
    pub cursor_line: usize,
    pub cursor_col: usize,
    pub selected_all: bool,
    pub scroll_row: usize,
    scroll_vp: ScrollViewport,
    browsing: bool,
    viewport_width: usize,
    viewport_height: usize,
    // Keep the user's target cell across short rows, empty lines and wide glyphs.
    preferred_col: Option<usize>,
    undo_stack: Vec<EditorSnapshot>,
    redo_stack: Vec<EditorSnapshot>,
}

impl Default for CommitMessageEditor {
    fn default() -> Self {
        Self {
            lines: vec![String::new()],
            cursor_line: 0,
            cursor_col: 0,
            selected_all: false,
            scroll_row: 0,
            scroll_vp: ScrollViewport::new(),
            browsing: false,
            viewport_width: 0,
            viewport_height: 0,
            preferred_col: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }
}

impl CommitMessageEditor {
    /// Edits and cursor moves already update the bounds between resizes.
    pub fn bind_viewport(&mut self, width: usize, height: usize) {
        if (self.viewport_width, self.viewport_height) == (width, height) {
            return;
        }
        if self.viewport_width != width {
            self.preferred_col = None;
        }
        self.viewport_width = width;
        self.viewport_height = height;
        let (rows, (cursor, _)) = self.visual_wrapped_lines(width);
        self.scroll_vp = self.viewport_for_rows(rows.len(), cursor, height);
        self.scroll_row = self.scroll_vp.offset();
    }

    pub(crate) fn viewport_for_rows(
        &self,
        total: usize,
        cursor: usize,
        height: usize,
    ) -> ScrollViewport {
        let mut vp = self.scroll_vp;
        if self.browsing {
            // A narrower pane can add many wrapped rows. Keep a manually
            // reached bottom pinned to the end through that reflow.
            let at_end = vp.offset() > 0 && vp.max_scroll() == Some(vp.offset());
            vp.bind_geometry(total, height);
            if at_end {
                vp.set_offset(total.saturating_sub(height));
            }
        } else {
            vp.ensure_visible(cursor, total, height);
        }
        vp
    }

    pub(super) fn scroll_by(&mut self, delta: isize) {
        // A wheel tick must not skip unread rows in a one- or two-row pane.
        let step = self.scroll_vp.page_step(3);
        let delta = delta.clamp(-step, step);
        let offset = self.scroll_vp.scroll_by(delta, 0);
        self.browsing |= offset != self.scroll_row;
        self.scroll_row = offset;
    }

    pub(super) fn scroll_to(&mut self, offset: usize) {
        self.scroll_vp.set_offset(offset);
        self.browsing |= self.scroll_vp.offset() != self.scroll_row;
        self.scroll_row = self.scroll_vp.offset();
    }

    /// Recomputes and clamps `scroll_row` against the last known viewport dimensions
    /// so the visual cursor row always stays within `[scroll_row, scroll_row + viewport_height)`.
    pub fn sync_scroll_to_cursor(&mut self) {
        self.browsing = false;
        self.preferred_col = None;
        self.ensure_cursor_visible();
    }

    fn ensure_cursor_visible(&mut self) {
        if self.viewport_height == 0 {
            return;
        }
        let width = self.viewport_width.max(1);
        let (wrapped, (cur_row, _)) = self.visual_wrapped_lines(width);
        self.scroll_vp
            .ensure_visible(cur_row, wrapped.len(), self.viewport_height);
        self.scroll_row = self.scroll_vp.offset();
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].is_empty()
    }

    pub fn set_text(&mut self, text: &str) {
        self.push_undo();
        let norm = text.replace("\r\n", "\n");
        self.lines = if norm.is_empty() {
            vec![String::new()]
        } else {
            norm.split('\n').map(ToString::to_string).collect()
        };
        self.cursor_line = self.lines.len().saturating_sub(1);
        self.cursor_col = self.lines[self.cursor_line].chars().count();
        self.selected_all = false;
        self.scroll_vp.reset();
        self.scroll_row = 0;
        self.sync_scroll_to_cursor();
    }

    pub fn clear(&mut self) {
        self.browsing = false;
        self.preferred_col = None;
        if !self.is_empty() {
            self.push_undo();
        }
        self.lines = vec![String::new()];
        self.cursor_line = 0;
        self.cursor_col = 0;
        self.selected_all = false;
        self.scroll_vp.reset();
        self.scroll_row = 0;
    }

    pub fn select_all(&mut self) {
        self.preferred_col = None;
        self.selected_all = !self.is_empty();
    }

    fn reset_buffer_without_undo(&mut self) {
        self.lines = vec![String::new()];
        self.cursor_line = 0;
        self.cursor_col = 0;
        self.selected_all = false;
        self.scroll_vp.reset();
        self.scroll_row = 0;
    }

    fn push_undo(&mut self) {
        if self.undo_stack.len() >= MAX_EDITOR_UNDO {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(EditorSnapshot {
            lines: self.lines.clone(),
            cursor_line: self.cursor_line,
            cursor_col: self.cursor_col,
        });
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(snap) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(EditorSnapshot {
            lines: self.lines.clone(),
            cursor_line: self.cursor_line,
            cursor_col: self.cursor_col,
        });
        self.lines = snap.lines;
        self.cursor_line = snap.cursor_line.min(self.lines.len().saturating_sub(1));
        self.cursor_col = snap
            .cursor_col
            .min(self.lines[self.cursor_line].chars().count());
        self.selected_all = false;
        self.sync_scroll_to_cursor();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(snap) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(EditorSnapshot {
            lines: self.lines.clone(),
            cursor_line: self.cursor_line,
            cursor_col: self.cursor_col,
        });
        self.lines = snap.lines;
        self.cursor_line = snap.cursor_line.min(self.lines.len().saturating_sub(1));
        self.cursor_col = snap
            .cursor_col
            .min(self.lines[self.cursor_line].chars().count());
        self.selected_all = false;
        self.sync_scroll_to_cursor();
        true
    }

    fn byte_idx_at(s: &str, char_col: usize) -> usize {
        s.char_indices()
            .nth(char_col)
            .map_or(s.len(), |(idx, _)| idx)
    }

    pub fn insert_char(&mut self, ch: char) {
        self.push_undo();
        if self.selected_all {
            self.reset_buffer_without_undo();
        }
        let line = &mut self.lines[self.cursor_line];
        let b = Self::byte_idx_at(line, self.cursor_col);
        line.insert(b, ch);
        self.cursor_col += 1;
        self.sync_scroll_to_cursor();
    }

    pub fn insert_newline(&mut self) {
        self.push_undo();
        if self.selected_all {
            self.reset_buffer_without_undo();
        }
        let line = &mut self.lines[self.cursor_line];
        let b = Self::byte_idx_at(line, self.cursor_col);
        let tail = line.split_off(b);
        self.cursor_line += 1;
        self.lines.insert(self.cursor_line, tail);
        self.cursor_col = 0;
        self.sync_scroll_to_cursor();
    }

    pub fn insert_paste(&mut self, pasted: &str) {
        if pasted.is_empty() {
            return;
        }
        self.push_undo();
        if self.selected_all {
            self.reset_buffer_without_undo();
        }
        let norm = pasted.replace("\r\n", "\n").replace('\r', "\n");
        let mut parts = norm.split('\n');
        let first = parts.next().unwrap_or("");
        let tail_after = {
            let line = &mut self.lines[self.cursor_line];
            let b = Self::byte_idx_at(line, self.cursor_col);
            let tail = line.split_off(b);
            line.push_str(first);
            tail
        };
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() {
            self.cursor_col += first.chars().count();
            self.lines[self.cursor_line].push_str(&tail_after);
        } else {
            for (idx, part) in rest.iter().enumerate() {
                self.cursor_line += 1;
                let mut s = (*part).to_string();
                if idx + 1 == rest.len() {
                    self.cursor_col = part.chars().count();
                    s.push_str(&tail_after);
                }
                self.lines.insert(self.cursor_line, s);
            }
        }
        self.sync_scroll_to_cursor();
    }

    pub fn backspace(&mut self) {
        if self.selected_all {
            self.clear();
            return;
        }
        if self.cursor_line == 0 && self.cursor_col == 0 {
            return;
        }
        self.push_undo();
        if self.cursor_col > 0 {
            let line = &mut self.lines[self.cursor_line];
            let start = Self::byte_idx_at(line, self.cursor_col - 1);
            let end = Self::byte_idx_at(line, self.cursor_col);
            line.replace_range(start..end, "");
            self.cursor_col -= 1;
        } else {
            let removed = self.lines.remove(self.cursor_line);
            self.cursor_line -= 1;
            self.cursor_col = self.lines[self.cursor_line].chars().count();
            self.lines[self.cursor_line].push_str(&removed);
        }
        self.sync_scroll_to_cursor();
    }

    pub fn delete_forward(&mut self) {
        if self.selected_all {
            self.clear();
            return;
        }
        let len = self.lines[self.cursor_line].chars().count();
        if self.cursor_col < len {
            self.push_undo();
            let line = &mut self.lines[self.cursor_line];
            let start = Self::byte_idx_at(line, self.cursor_col);
            let end = Self::byte_idx_at(line, self.cursor_col + 1);
            line.replace_range(start..end, "");
        } else if self.cursor_line + 1 < self.lines.len() {
            self.push_undo();
            let next = self.lines.remove(self.cursor_line + 1);
            self.lines[self.cursor_line].push_str(&next);
        }
        self.sync_scroll_to_cursor();
    }

    pub fn delete_word_backward(&mut self) {
        if self.selected_all {
            self.clear();
            return;
        }
        if self.cursor_col == 0 {
            self.backspace();
            return;
        }
        self.push_undo();
        let line = &mut self.lines[self.cursor_line];
        let chars: Vec<char> = line.chars().collect();
        let mut new_col = self.cursor_col;
        while new_col > 0 && chars[new_col - 1].is_whitespace() {
            new_col -= 1;
        }
        while new_col > 0 && !chars[new_col - 1].is_whitespace() {
            new_col -= 1;
        }
        let start = Self::byte_idx_at(line, new_col);
        let end = Self::byte_idx_at(line, self.cursor_col);
        line.replace_range(start..end, "");
        self.cursor_col = new_col;
        self.sync_scroll_to_cursor();
    }

    pub fn delete_to_line_start(&mut self) {
        if self.selected_all {
            self.clear();
            return;
        }
        if self.cursor_col == 0 {
            return;
        }
        self.push_undo();
        let line = &mut self.lines[self.cursor_line];
        let end = Self::byte_idx_at(line, self.cursor_col);
        line.replace_range(..end, "");
        self.cursor_col = 0;
        self.sync_scroll_to_cursor();
    }

    pub fn move_left(&mut self) {
        self.selected_all = false;
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
        } else if self.cursor_line > 0 {
            self.cursor_line -= 1;
            self.cursor_col = self.lines[self.cursor_line].chars().count();
        }
        self.sync_scroll_to_cursor();
    }

    pub fn move_right(&mut self) {
        self.selected_all = false;
        let len = self.lines[self.cursor_line].chars().count();
        if self.cursor_col < len {
            self.cursor_col += 1;
        } else if self.cursor_line + 1 < self.lines.len() {
            self.cursor_line += 1;
            self.cursor_col = 0;
        }
        self.sync_scroll_to_cursor();
    }

    pub fn move_up(&mut self) {
        self.move_vertical(-1);
    }

    pub fn move_down(&mut self) {
        self.move_vertical(1);
    }

    fn move_vertical(&mut self, delta: isize) {
        self.selected_all = false;
        // Before the first render there is no known soft-wrap boundary.
        let width = if self.viewport_width == 0 {
            usize::MAX
        } else {
            self.viewport_width
        };
        let (rows, (row, col)) = self.visual_wrapped_lines(width);
        let Some(target) = row.checked_add_signed(delta).filter(|&r| r < rows.len()) else {
            if self.browsing {
                self.sync_scroll_to_cursor();
            }
            return;
        };
        let goal = *self.preferred_col.get_or_insert(col);
        self.set_visual_cursor(&rows, target, goal);
    }

    pub(super) fn place_cursor(&mut self, row: usize, col: usize) {
        self.selected_all = false;
        self.preferred_col = None;
        let (rows, _) = self.visual_wrapped_lines(self.viewport_width);
        if row >= rows.len() {
            // A click below the draft should append, not replace the selected text.
            self.set_visual_cursor(&rows, rows.len() - 1, usize::MAX);
        } else {
            self.set_visual_cursor(&rows, row, col);
        }
    }

    fn set_visual_cursor(&mut self, rows: &[WrappedEditorLine], row: usize, col: usize) {
        self.browsing = false;
        let line = &rows[row];
        let continues = rows
            .get(row + 1)
            .is_some_and(|next| next.logical_line == line.logical_line);
        let mut cells = 0;
        let mut offset = 0;
        let mut last_glyph = 0;
        for (i, ch) in line.text.chars().enumerate() {
            let width = ch.width().unwrap_or(0);
            if width > 0 {
                last_glyph = i;
            }
            cells += width;
            if cells > col {
                // Both cells of a wide glyph resolve to its leading character.
                break;
            }
            offset = i + 1;
        }
        // A soft-wrap boundary belongs to the next visual row. Stay on this
        // row when a click or a vertical move lands in its trailing padding.
        if continues {
            offset = offset.min(last_glyph);
        }
        self.cursor_line = line.logical_line;
        self.cursor_col = line.char_start + offset;
        self.scroll_vp
            .ensure_visible(row, rows.len(), self.viewport_height);
        self.scroll_row = self.scroll_vp.offset();
    }

    pub fn move_home(&mut self) {
        self.selected_all = false;
        self.cursor_col = 0;
        self.sync_scroll_to_cursor();
    }

    pub fn move_end(&mut self) {
        self.selected_all = false;
        self.cursor_col = self.lines[self.cursor_line].chars().count();
        self.sync_scroll_to_cursor();
    }

    pub fn subject_char_count(&self) -> usize {
        self.lines.first().map_or(0, |l| l.chars().count())
    }

    pub fn needs_blank_second_line_hint(&self) -> bool {
        self.lines.len() >= 2 && !self.lines[1].trim().is_empty()
    }

    /// Soft-wraps logical lines to `width` terminal columns and computes visual `(row, col)` cursor.
    pub fn visual_wrapped_lines(&self, width: usize) -> (Vec<WrappedEditorLine>, (usize, usize)) {
        let width = width.max(1);
        let mut out = Vec::new();
        let mut cursor_vis = (0usize, 0usize);

        for (l_idx, line) in self.lines.iter().enumerate() {
            if line.is_empty() {
                if l_idx == self.cursor_line {
                    cursor_vis = (out.len(), 0);
                }
                out.push(WrappedEditorLine {
                    logical_line: l_idx,
                    char_start: 0,
                    text: String::new(),
                });
                continue;
            }

            let mut seg = String::new();
            let mut seg_w = 0usize;
            let mut seg_start = 0usize;
            let mut placed_cursor = false;

            for (c_idx, ch) in line.chars().enumerate() {
                let cw = ch.width().unwrap_or(0);
                if seg_w + cw > width && !seg.is_empty() {
                    if l_idx == self.cursor_line
                        && !placed_cursor
                        && self.cursor_col >= seg_start
                        && self.cursor_col < c_idx
                    {
                        let prefix_w: usize = seg
                            .chars()
                            .take(self.cursor_col - seg_start)
                            .map(|c| c.width().unwrap_or(0))
                            .sum();
                        cursor_vis = (out.len(), prefix_w);
                        placed_cursor = true;
                    }
                    out.push(WrappedEditorLine {
                        logical_line: l_idx,
                        char_start: seg_start,
                        text: std::mem::take(&mut seg),
                    });
                    seg_start = c_idx;
                    seg_w = 0;
                }
                seg.push(ch);
                seg_w += cw;
            }

            if l_idx == self.cursor_line && !placed_cursor {
                let offset = self.cursor_col.saturating_sub(seg_start);
                let prefix_w: usize = seg
                    .chars()
                    .take(offset)
                    .map(|c| c.width().unwrap_or(0))
                    .sum();
                cursor_vis = (out.len(), prefix_w.min(width));
            }
            out.push(WrappedEditorLine {
                logical_line: l_idx,
                char_start: seg_start,
                text: seg,
            });
        }

        (out, cursor_vis)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_editor_wheel_covers_short_views_and_keeps_the_end_on_resize() {
        let mut ed = CommitMessageEditor::default();
        ed.bind_viewport(8, 2);
        ed.set_text("0123456789abcdef0123456789abcdef");
        assert_eq!(ed.scroll_row, 2);
        ed.scroll_by(-3);
        assert_eq!(ed.scroll_row, 1);
        ed.scroll_by(3);
        ed.bind_viewport(4, 1);
        assert_eq!(ed.scroll_row, 7);
        ed.scroll_by(-3);
        assert_eq!(ed.scroll_row, 6);
        ed.move_down();
        assert_eq!(ed.scroll_row, 7);
    }

    #[test]
    fn commit_editor_vertical_goal_survives_short_rows_and_blank_lines() {
        let mut ed = CommitMessageEditor::default();
        ed.bind_viewport(5, 2);
        ed.set_text("abcd中X\n\n1234");
        for (line, col) in [(1, 0), (0, 6), (0, 3)] {
            ed.move_up();
            ed.bind_viewport(5, 2);
            assert_eq!((ed.cursor_line, ed.cursor_col), (line, col));
        }
        // 中 wraps before the final empty cell of the first row. The caret
        // must stay on the first row, rather than jumping back to the second.
        assert_eq!(ed.scroll_row, 0);
        for _ in 0..3 {
            ed.move_down();
        }
        assert_eq!((ed.cursor_line, ed.cursor_col), (2, 4));
        ed.place_cursor(1, 1);
        assert_eq!((ed.cursor_line, ed.cursor_col), (0, 4));
        ed.move_up();
        assert_eq!((ed.cursor_line, ed.cursor_col), (0, 0));
    }

    #[test]
    fn commit_editor_click_below_selected_draft_appends_without_replacing() {
        let mut ed = CommitMessageEditor::default();
        ed.bind_viewport(6, 5);
        ed.set_text("123456\n目标");
        ed.select_all();
        ed.place_cursor(4, 0);
        ed.insert_char('!');
        assert_eq!(ed.text(), "123456\n目标!");
        ed.move_up();
        assert_eq!((ed.cursor_line, ed.cursor_col), (0, 5));
        ed.bind_viewport(4, 5);
        ed.move_down();
        assert_eq!((ed.cursor_line, ed.cursor_col), (1, 0));
    }
}
