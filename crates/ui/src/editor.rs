//! Pure editor view-model integrating `nexo-editor-core` (`DocumentBuffer`, `EditHistory`)
//! with grapheme-aware cursor/selection movement, line virtualization, and UTF-16 IME mapping.

use std::io;
use std::ops::Range;

use nexo_contracts::{Edit, Revision, ServiceError, TextRange};
use nexo_editor_core::syntax::worker::{Request, SyntaxWorker, Ticket};
use nexo_editor_core::syntax::{Syntax, Version};
use nexo_editor_core::{DocumentBuffer, EditHistory, Position, Selection};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelChange {
    Edit {
        base_revision: u64,
        next_revision: u64,
        bytes: Range<usize>,
        replacement: String,
    },
    Snapshot {
        revision: u64,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineEnding {
    Lf,
    Crlf,
    Mixed,
}

impl LineEnding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::Crlf => "CRLF",
            Self::Mixed => "Mixto",
        }
    }

    pub fn default_newline(self) -> &'static str {
        match self {
            Self::Crlf => "\r\n",
            Self::Lf | Self::Mixed => "\n",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LineSpan {
    /// Content byte range inside `snapshot` (excluding `\r\n` or `\n`).
    pub content: Range<usize>,
    /// End byte offset including line terminator (`\r\n` or `\n`).
    pub full_end: usize,
}

pub struct EditorModel {
    history: EditHistory,
    snapshot: String,
    lines: Vec<LineSpan>,
    line_ending: LineEnding,
    anchor: usize,
    head: usize,
    marked_range: Option<Range<usize>>,
    preferred_grapheme_col: Option<usize>,
    read_only: bool,
    track_syntax_changes: bool,
    pending_syntax_changes: Vec<ModelChange>,
    pub scroll_top_line: usize,
    pub scroll_x: f32,
}

impl EditorModel {
    pub fn from_text(text: &str) -> Self {
        Self::build(text, false)
    }

    pub fn from_text_read_only(text: &str) -> Self {
        Self::build(text, true)
    }

    fn build(text: &str, read_only: bool) -> Self {
        let buffer = DocumentBuffer::new(text);
        let history = EditHistory::new(buffer);
        let mut model = Self {
            history,
            snapshot: String::new(),
            lines: Vec::new(),
            line_ending: LineEnding::Lf,
            anchor: 0,
            head: 0,
            marked_range: None,
            preferred_grapheme_col: None,
            read_only,
            track_syntax_changes: false,
            pending_syntax_changes: Vec::new(),
            scroll_top_line: 0,
            scroll_x: 0.0,
        };
        model.sync_snapshot();
        model
    }

    pub fn text(&self) -> &str {
        &self.snapshot
    }

    pub fn len_bytes(&self) -> usize {
        self.snapshot.len()
    }

    pub fn line_count(&self) -> usize {
        self.lines.len().max(1)
    }

    pub fn line_str(&self, line_idx: usize) -> &str {
        let span = &self.lines[line_idx];
        &self.snapshot[span.content.clone()]
    }

    pub fn line_span(&self, line_idx: usize) -> &LineSpan {
        &self.lines[line_idx]
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn revision(&self) -> Revision {
        self.history.revision()
    }

    pub fn is_dirty(&self) -> bool {
        self.history.is_dirty()
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn set_track_syntax_changes(&mut self, enabled: bool) {
        self.track_syntax_changes = enabled;
        if !enabled {
            self.pending_syntax_changes.clear();
        }
    }

    pub fn take_syntax_changes(&mut self) -> Vec<ModelChange> {
        std::mem::take(&mut self.pending_syntax_changes)
    }

    pub fn spawn_syntax_worker(
        &self,
        syntax: Syntax,
        version: Version,
        queue_capacity: usize,
    ) -> io::Result<(SyntaxWorker, Ticket)> {
        SyntaxWorker::spawn(
            syntax,
            version,
            self.history.buffer().syntax_snapshot(),
            queue_capacity,
        )
    }

    pub fn syntax_snapshot_request(&self, version: Version) -> Request {
        Request::Snapshot {
            version,
            rope: self.history.buffer().syntax_snapshot(),
        }
    }

    fn record_syntax_edit(
        &mut self,
        base_revision: u64,
        next_revision: u64,
        bytes: Range<usize>,
        replacement: &str,
    ) {
        if !self.track_syntax_changes || next_revision == base_revision {
            return;
        }
        const MAX_PENDING_SYNTAX_DELTAS: usize = 32;
        if self.pending_syntax_changes.len() >= MAX_PENDING_SYNTAX_DELTAS
            || matches!(
                self.pending_syntax_changes.last(),
                Some(ModelChange::Snapshot { .. })
            )
        {
            self.pending_syntax_changes.clear();
            self.pending_syntax_changes.push(ModelChange::Snapshot {
                revision: next_revision,
            });
        } else {
            self.pending_syntax_changes.push(ModelChange::Edit {
                base_revision,
                next_revision,
                bytes,
                replacement: replacement.to_owned(),
            });
        }
    }

    fn record_syntax_snapshot(&mut self, revision: u64) {
        if !self.track_syntax_changes {
            return;
        }
        self.pending_syntax_changes.clear();
        self.pending_syntax_changes
            .push(ModelChange::Snapshot { revision });
    }

    pub fn mark_saved(&mut self) -> Result<(), ServiceError> {
        self.mark_saved_revision(self.history.revision())
    }

    pub fn mark_saved_revision(&mut self, expected: Revision) -> Result<(), ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        self.history.mark_saved(expected)
    }

    pub fn selection(&self) -> Selection {
        self.history
            .buffer()
            .selection(self.anchor, self.head)
            .expect("editor anchor/head must remain valid UTF-8 boundaries")
    }

    pub fn selection_range(&self) -> Range<usize> {
        self.selection().range().0
    }

    pub fn cursor_byte(&self) -> usize {
        self.head
    }

    pub fn selection_reversed(&self) -> bool {
        self.head < self.anchor
    }

    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.marked_range.clone()
    }

    pub fn cursor_position(&self) -> Position {
        self.history
            .buffer()
            .position(self.head)
            .expect("head must be a valid position")
    }

    /// 1-based `(line, grapheme_column)` for human display in the status bar.
    pub fn cursor_display_coords(&self) -> (usize, usize) {
        let pos = self.cursor_position();
        let line_text = self.line_str(pos.line);
        let col_bytes = pos.byte_column.min(line_text.len());
        let grapheme_col = line_text[..col_bytes].graphemes(true).count();
        (pos.line + 1, grapheme_col + 1)
    }

    pub fn selected_text(&self) -> Option<&str> {
        let range = self.selection_range();
        if range.is_empty() {
            None
        } else {
            self.snapshot.get(range)
        }
    }

    pub fn visible_line_range(&self, viewport_height: f32, line_height: f32) -> Range<usize> {
        let total = self.line_count();
        if total == 0 || line_height <= 0.0 || viewport_height <= 0.0 {
            return 0..total.min(1);
        }
        let visible_rows = (viewport_height / line_height).ceil().max(1.0) as usize + 1;
        let start = self.scroll_top_line.min(total.saturating_sub(1));
        let end = (start + visible_rows).min(total);
        start..end
    }

    pub fn scroll_by_lines(&mut self, delta: isize) {
        let max_top = self.line_count().saturating_sub(1) as isize;
        let next = (self.scroll_top_line as isize + delta).clamp(0, max_top);
        self.scroll_top_line = next as usize;
    }

    pub fn scroll_x_by(&mut self, delta: f32) {
        self.scroll_x = (self.scroll_x + delta).max(0.0);
    }

    pub fn ensure_cursor_visible(&mut self, viewport_lines: usize) {
        let rows = viewport_lines.max(1);
        let line = self.cursor_position().line;
        if line < self.scroll_top_line {
            self.scroll_top_line = line;
        } else if line >= self.scroll_top_line + rows {
            self.scroll_top_line = line + 1 - rows;
        }
    }

    pub fn set_cursor_byte(&mut self, byte: usize, extend: bool) {
        let clamped = self.snap_byte_to_boundary(byte);
        if extend {
            self.head = clamped;
        } else {
            self.anchor = clamped;
            self.head = clamped;
        }
        self.preferred_grapheme_col = None;
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.head = self.snapshot.len();
        self.preferred_grapheme_col = None;
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && self.anchor != self.head {
            let start = self.selection_range().start;
            self.anchor = start;
            self.head = start;
            self.preferred_grapheme_col = None;
            return;
        }
        let next = self.prev_grapheme_boundary(self.head);
        self.move_head(next, extend);
        self.preferred_grapheme_col = None;
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend && self.anchor != self.head {
            let end = self.selection_range().end;
            self.anchor = end;
            self.head = end;
            self.preferred_grapheme_col = None;
            return;
        }
        let next = self.next_grapheme_boundary(self.head);
        self.move_head(next, extend);
        self.preferred_grapheme_col = None;
    }

    pub fn move_home(&mut self, extend: bool) {
        let line_idx = self.cursor_position().line;
        let target = self.lines[line_idx].content.start;
        self.move_head(target, extend);
        self.preferred_grapheme_col = None;
    }

    pub fn move_end(&mut self, extend: bool) {
        let line_idx = self.cursor_position().line;
        let target = self.lines[line_idx].content.end;
        self.move_head(target, extend);
        self.preferred_grapheme_col = None;
    }

    pub fn move_doc_start(&mut self, extend: bool) {
        self.move_head(0, extend);
        self.preferred_grapheme_col = None;
    }

    pub fn move_doc_end(&mut self, extend: bool) {
        self.move_head(self.snapshot.len(), extend);
        self.preferred_grapheme_col = None;
    }

    pub fn move_up(&mut self, extend: bool) {
        self.move_vertical(-1, extend);
    }

    pub fn move_down(&mut self, extend: bool) {
        self.move_vertical(1, extend);
    }

    pub fn page_up(&mut self, viewport_lines: usize, extend: bool) {
        let step = viewport_lines.max(1) as isize;
        self.move_vertical(-step, extend);
    }

    pub fn page_down(&mut self, viewport_lines: usize, extend: bool) {
        let step = viewport_lines.max(1) as isize;
        self.move_vertical(step, extend);
    }

    fn move_vertical(&mut self, delta: isize, extend: bool) {
        let pos = self.cursor_position();
        let line_text = self.line_str(pos.line);
        let current_col = line_text[..pos.byte_column.min(line_text.len())]
            .graphemes(true)
            .count();
        let target_col = *self.preferred_grapheme_col.get_or_insert(current_col);
        let target_line =
            (pos.line as isize + delta).clamp(0, (self.line_count() - 1) as isize) as usize;
        let next_byte = self.byte_at_line_grapheme(target_line, target_col);
        self.move_head(next_byte, extend);
    }

    fn move_head(&mut self, byte: usize, extend: bool) {
        self.head = byte;
        if !extend {
            self.anchor = byte;
        }
    }

    pub fn insert_text(&mut self, text: &str) -> Result<(), ServiceError> {
        let range = self.selection_range();
        self.replace_range_bytes(range, text)
    }

    pub fn insert_newline(&mut self) -> Result<(), ServiceError> {
        let nl = self.line_ending.default_newline().to_string();
        self.insert_text(&nl)
    }

    pub fn insert_tab(&mut self) -> Result<(), ServiceError> {
        self.insert_text("    ")
    }

    pub fn backspace(&mut self) -> Result<(), ServiceError> {
        let range = self.selection_range();
        let target = if range.is_empty() {
            let prev = self.prev_grapheme_boundary(range.start);
            prev..range.start
        } else {
            range
        };
        if target.is_empty() {
            return Ok(());
        }
        self.replace_range_bytes(target, "")
    }

    pub fn delete(&mut self) -> Result<(), ServiceError> {
        let range = self.selection_range();
        let target = if range.is_empty() {
            let next = self.next_grapheme_boundary(range.end);
            range.end..next
        } else {
            range
        };
        if target.is_empty() {
            return Ok(());
        }
        self.replace_range_bytes(target, "")
    }

    pub fn undo(&mut self) -> Result<bool, ServiceError> {
        if self.read_only {
            return Ok(false);
        }
        let changed = self.history.undo()?;
        if changed {
            self.marked_range = None;
            self.sync_snapshot();
            self.clamp_selection();
            self.record_syntax_snapshot(self.history.revision().0);
        }
        Ok(changed)
    }

    pub fn redo(&mut self) -> Result<bool, ServiceError> {
        if self.read_only {
            return Ok(false);
        }
        let changed = self.history.redo()?;
        if changed {
            self.marked_range = None;
            self.sync_snapshot();
            self.clamp_selection();
            self.record_syntax_snapshot(self.history.revision().0);
        }
        Ok(changed)
    }

    pub fn replace_range_bytes(
        &mut self,
        range: Range<usize>,
        replacement: &str,
    ) -> Result<(), ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        let expected = self.history.revision();
        let start = range.start;
        let edit = Edit {
            range: TextRange(range.clone()),
            replacement: replacement.to_owned(),
        };
        let next_rev = self.history.apply_transaction(expected, &[edit])?;
        self.marked_range = None;
        self.sync_snapshot();
        self.record_syntax_edit(expected.0, next_rev.0, range, replacement);
        let next_pos = (start + replacement.len()).min(self.snapshot.len());
        let snapped = self.snap_byte_to_boundary(next_pos);
        self.anchor = snapped;
        self.head = snapped;
        self.preferred_grapheme_col = None;
        Ok(())
    }

    pub fn utf16_offset_from_utf8(&self, utf8_offset: usize) -> usize {
        let clamped = utf8_offset.min(self.snapshot.len());
        let mut utf16 = 0;
        let mut utf8 = 0;
        for ch in self.snapshot.chars() {
            if utf8 >= clamped {
                break;
            }
            utf8 += ch.len_utf8();
            utf16 += ch.len_utf16();
        }
        utf16
    }

    pub fn utf8_offset_from_utf16(&self, utf16_offset: usize) -> usize {
        let mut utf16 = 0;
        let mut utf8 = 0;
        for ch in self.snapshot.chars() {
            if utf16 >= utf16_offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    pub fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16_offset_from_utf8(range.start)..self.utf16_offset_from_utf8(range.end)
    }

    pub fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.utf8_offset_from_utf16(range_utf16.start)..self.utf8_offset_from_utf16(range_utf16.end)
    }

    pub fn text_for_utf16_range(&self, range_utf16: Range<usize>) -> (Range<usize>, String) {
        let range = self.range_from_utf16(&range_utf16);
        let actual_utf16 = self.range_to_utf16(&range);
        (actual_utf16, self.snapshot[range].to_string())
    }

    pub fn unmark_text(&mut self) {
        self.marked_range = None;
    }

    pub fn replace_text_utf16(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
    ) -> Result<(), ServiceError> {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selection_range());
        self.replace_range_bytes(range, new_text)
    }

    pub fn replace_and_mark_text_utf16(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
    ) -> Result<(), ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selection_range());
        let start = range.start;
        self.replace_range_bytes(range, new_text)?;
        if !new_text.is_empty() {
            self.marked_range = Some(start..start + new_text.len());
        } else {
            self.marked_range = None;
        }
        if let Some(rel_utf16) = new_selected_range_utf16 {
            let rel_start =
                self.utf8_offset_from_utf16(self.utf16_offset_from_utf8(start) + rel_utf16.start);
            let rel_end =
                self.utf8_offset_from_utf16(self.utf16_offset_from_utf8(start) + rel_utf16.end);
            self.anchor = rel_start;
            self.head = rel_end;
        }
        Ok(())
    }

    pub fn byte_at_line_grapheme(&self, line_idx: usize, grapheme_col: usize) -> usize {
        let span = &self.lines[line_idx.min(self.line_count() - 1)];
        let content = &self.snapshot[span.content.clone()];
        let rel = content
            .grapheme_indices(true)
            .nth(grapheme_col)
            .map(|(idx, _)| idx)
            .unwrap_or(content.len());
        span.content.start + rel
    }

    fn prev_grapheme_boundary(&self, offset: usize) -> usize {
        if offset == 0 {
            return 0;
        }
        let pos = self.history.buffer().position(offset).unwrap_or(Position {
            line: 0,
            byte_column: 0,
        });
        if pos.byte_column == 0 && pos.line > 0 {
            return self.lines[pos.line - 1].content.end;
        }
        let line_start = self.lines[pos.line].content.start;
        let prefix = &self.snapshot[line_start..offset];
        let prev_rel = prefix
            .grapheme_indices(true)
            .next_back()
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        line_start + prev_rel
    }

    fn next_grapheme_boundary(&self, offset: usize) -> usize {
        if offset >= self.snapshot.len() {
            return self.snapshot.len();
        }
        let pos = self.history.buffer().position(offset).unwrap_or(Position {
            line: self.line_count() - 1,
            byte_column: 0,
        });
        let span = &self.lines[pos.line];
        if offset >= span.content.end {
            if pos.line + 1 < self.line_count() {
                return self.lines[pos.line + 1].content.start;
            }
            return self.snapshot.len();
        }
        let tail = &self.snapshot[offset..span.content.end];
        let step = tail.graphemes(true).next().map(str::len).unwrap_or(0);
        offset + step
    }

    fn snap_byte_to_boundary(&self, byte: usize) -> usize {
        let mut target = byte.min(self.snapshot.len());
        while target > 0 && !self.snapshot.is_char_boundary(target) {
            target -= 1;
        }
        if self.history.buffer().position(target).is_err() && target > 0 {
            // Between `\r` and `\n`: snap back before `\r`.
            target -= 1;
        }
        target
    }

    fn clamp_selection(&mut self) {
        self.anchor = self.snap_byte_to_boundary(self.anchor);
        self.head = self.snap_byte_to_boundary(self.head);
        self.preferred_grapheme_col = None;
    }

    fn sync_snapshot(&mut self) {
        let mut bytes = Vec::with_capacity(self.history.buffer().len_bytes());
        self.history
            .buffer()
            .write_to(&mut bytes)
            .expect("Vec write never fails");
        self.snapshot = String::from_utf8(bytes).expect("DocumentBuffer guarantees valid UTF-8");
        self.rebuild_line_index();
    }

    fn rebuild_line_index(&mut self) {
        self.lines.clear();
        let bytes = self.snapshot.as_bytes();
        let mut start = 0;
        let mut i = 0;
        let mut saw_lf = false;
        let mut saw_crlf = false;

        while i < bytes.len() {
            if bytes[i] == b'\n' {
                let content_end = if i > start && bytes[i - 1] == b'\r' {
                    saw_crlf = true;
                    i - 1
                } else {
                    saw_lf = true;
                    i
                };
                self.lines.push(LineSpan {
                    content: start..content_end,
                    full_end: i + 1,
                });
                start = i + 1;
            }
            i += 1;
        }
        self.lines.push(LineSpan {
            content: start..bytes.len(),
            full_end: bytes.len(),
        });

        self.line_ending = match (saw_lf, saw_crlf) {
            (true, true) => LineEnding::Mixed,
            (false, true) => LineEnding::Crlf,
            _ => LineEnding::Lf,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grapheme_navigation_selection_and_crlf_handling() {
        let mut ed = EditorModel::from_text("é🚀\r\n中a");
        assert_eq!(ed.line_count(), 2);
        assert_eq!(ed.line_ending(), LineEnding::Crlf);

        ed.move_right(false);
        assert_eq!(ed.cursor_display_coords(), (1, 2));
        ed.move_right(false);
        assert_eq!(ed.cursor_display_coords(), (1, 3));
        // Jump across CRLF as one line break
        ed.move_right(false);
        assert_eq!(ed.cursor_display_coords(), (2, 1));

        ed.move_right(true);
        assert_eq!(ed.selected_text(), Some("中"));
        ed.move_up(true);
        assert_eq!(ed.cursor_display_coords(), (1, 2));
        assert_eq!(ed.selected_text(), Some("🚀\r\n"));
    }

    #[test]
    fn edit_transactions_undo_redo_and_dirty_state() {
        let mut ed = EditorModel::from_text("hola\r\nmundo");
        assert!(!ed.is_dirty());
        ed.move_end(false);
        ed.insert_text(" 🚀").unwrap();
        assert!(ed.is_dirty());
        assert_eq!(ed.line_str(0), "hola 🚀");

        ed.insert_newline().unwrap();
        assert_eq!(ed.line_count(), 3);
        assert_eq!(ed.line_ending(), LineEnding::Crlf);

        assert!(ed.undo().unwrap());
        assert_eq!(ed.line_count(), 2);
        assert!(ed.undo().unwrap());
        assert_eq!(ed.text(), "hola\r\nmundo");
        assert!(!ed.is_dirty());
        assert!(ed.redo().unwrap());
        assert_eq!(ed.line_str(0), "hola 🚀");
    }

    #[test]
    fn virtualized_visible_range_slices_large_document() {
        let mut big = String::new();
        for idx in 0..10_000 {
            big.push_str(&format!("linea {idx}\n"));
        }
        let mut ed = EditorModel::from_text(&big);
        assert_eq!(ed.line_count(), 10_001);
        let range = ed.visible_line_range(400.0, 20.0);
        assert_eq!(range, 0..21);
        ed.scroll_by_lines(500);
        let mid = ed.visible_line_range(400.0, 20.0);
        assert_eq!(mid, 500..521);
    }

    #[test]
    fn ime_utf16_marking_and_commit_with_emoji() {
        let mut ed = EditorModel::from_text("a🚀b");
        // UTF-16 offset after "a🚀" is 1 + 2 = 3
        ed.set_cursor_byte(5, false);
        assert_eq!(ed.utf16_offset_from_utf8(ed.cursor_byte()), 3);
        ed.replace_and_mark_text_utf16(None, "漢", None).unwrap();
        assert!(ed.marked_range().is_some());
        assert_eq!(ed.text(), "a🚀漢b");
        ed.replace_text_utf16(None, "漢字").unwrap();
        assert!(ed.marked_range().is_none());
        assert_eq!(ed.text(), "a🚀漢字b");
    }

    #[test]
    fn read_only_model_blocks_mutations_and_ime_while_allowing_selection() {
        let mut ed = EditorModel::from_text_read_only("Copia previa 🚀\nlinea 2");
        assert!(ed.is_read_only());

        assert_eq!(ed.insert_text("X"), Err(ServiceError::UnsupportedContent));
        assert_eq!(ed.insert_newline(), Err(ServiceError::UnsupportedContent));
        assert_eq!(ed.insert_tab(), Err(ServiceError::UnsupportedContent));
        assert_eq!(
            ed.replace_text_utf16(None, "paste"),
            Err(ServiceError::UnsupportedContent)
        );
        assert_eq!(
            ed.replace_and_mark_text_utf16(None, "漢", None),
            Err(ServiceError::UnsupportedContent)
        );
        assert!(ed.marked_range().is_none());
        ed.move_right(false);
        assert_eq!(ed.backspace(), Err(ServiceError::UnsupportedContent));
        assert_eq!(ed.delete(), Err(ServiceError::UnsupportedContent));
        assert!(!ed.undo().unwrap());
        assert!(!ed.redo().unwrap());

        assert_eq!(ed.revision(), Revision(0));
        assert!(!ed.is_dirty());
        assert_eq!(ed.text(), "Copia previa 🚀\nlinea 2");

        // Selection and copying remain fully functional
        ed.select_all();
        assert_eq!(ed.selected_text(), Some("Copia previa 🚀\nlinea 2"));
    }
}
