//! Pure editor view-model integrating `nexo-editor-core` (`DocumentBuffer`, `EditHistory`)
//! with grapheme-aware cursor/selection movement, line virtualization, and UTF-16 IME mapping.

use std::io;
use std::ops::Range;

use nexo_contracts::{Edit, Revision, ServiceError, TextRange};
use nexo_editor_core::syntax::worker::{Request, SyntaxWorker, Ticket};
use nexo_editor_core::syntax::{Syntax, Version};
use nexo_editor_core::{DocumentBuffer, EditHistory, Position, Selection};
use unicode_segmentation::UnicodeSegmentation;

use crate::emmet::{
    EmmetLanguage, EmmetOptions, expand_abbreviation, extract_abbreviation_at_cursor,
};
use crate::web_editing::{
    WebEditLanguage, WebEditResult, compute_backspace_pair_edit, compute_char_edit,
    compute_enter_edit, compute_toggle_comment,
};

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

#[derive(Clone, Debug)]
struct PendingEmmetStop {
    bytes_from_end: usize,
    guard_suffix: String,
}

#[derive(Clone, Debug)]
struct ProvisionalComposition {
    origin_anchor: usize,
    origin_head: usize,
    origin_range: Range<usize>,
}

pub struct EditorModel {
    history: EditHistory,
    snapshot: String,
    lines: Vec<LineSpan>,
    line_ending: LineEnding,
    anchor: usize,
    head: usize,
    marked_range: Option<Range<usize>>,
    provisional: Option<ProvisionalComposition>,
    preferred_grapheme_col: Option<usize>,
    read_only: bool,
    track_syntax_changes: bool,
    pending_syntax_changes: Vec<ModelChange>,
    pub scroll_top_line: usize,
    pub scroll_x: f32,
    pending_emmet_stops: Vec<PendingEmmetStop>,
    pending_emmet_start: usize,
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
            provisional: None,
            preferred_grapheme_col: None,
            read_only,
            track_syntax_changes: false,
            pending_syntax_changes: Vec::new(),
            scroll_top_line: 0,
            scroll_x: 0.0,
            pending_emmet_stops: Vec::new(),
            pending_emmet_start: 0,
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
        if self.provisional.is_some() {
            DocumentBuffer::new(&self.snapshot)
                .selection(self.anchor, self.head)
                .expect("editor anchor/head must remain valid UTF-8 boundaries")
        } else {
            self.history
                .buffer()
                .selection(self.anchor, self.head)
                .expect("editor anchor/head must remain valid UTF-8 boundaries")
        }
    }

    pub fn selection_range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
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

    pub fn has_provisional_composition(&self) -> bool {
        self.provisional.is_some()
    }

    pub fn cursor_position(&self) -> Position {
        self.position_in_snapshot(self.head)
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
        self.pending_emmet_stops.clear();
    }

    /// Returns `true` when `range` is ordered, within bounds, and lies on UTF-8 boundaries.
    pub fn validate_utf8_range(&self, range: &Range<usize>) -> bool {
        range.start <= range.end
            && range.end <= self.snapshot.len()
            && self.snapshot.is_char_boundary(range.start)
            && self.snapshot.is_char_boundary(range.end)
    }

    /// Selects an exact UTF-8 byte range after verifying `expected_revision` (when supplied)
    /// and valid scalar boundaries without silently snapping stale offsets.
    pub fn select_utf8_range(
        &mut self,
        expected_revision: Option<Revision>,
        range: Range<usize>,
    ) -> Result<(), ServiceError> {
        if let Some(expected) = expected_revision {
            let actual = self.history.revision();
            if actual != expected {
                return Err(ServiceError::StaleRevision { actual });
            }
        }
        if !self.validate_utf8_range(&range) {
            return Err(ServiceError::InvalidRange);
        }
        self.anchor = range.start;
        self.head = range.end;
        self.preferred_grapheme_col = None;
        Ok(())
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.head = self.snapshot.len();
        self.preferred_grapheme_col = None;
        self.pending_emmet_stops.clear();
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
        self.pending_emmet_stops.clear();
    }

    pub fn insert_text(&mut self, text: &str) -> Result<(), ServiceError> {
        let range = self.selection_range();
        self.replace_range_bytes(range, text)
    }

    pub fn insert_newline(&mut self) -> Result<(), ServiceError> {
        let nl = self.line_ending.default_newline().to_string();
        self.insert_text(&nl)
    }

    pub fn insert_typed_char_smart(
        &mut self,
        text: &str,
        lang: WebEditLanguage,
    ) -> Result<(), ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        if self.marked_range.is_some() {
            return self.insert_text(text);
        }
        let mut chars = text.chars();
        if let (Some(ch), None) = (chars.next(), chars.next())
            && let Some(res) = compute_char_edit(&self.snapshot, self.anchor, self.head, ch, lang)
        {
            return self.apply_web_edit_result(res);
        }
        self.insert_text(text)
    }

    pub fn insert_newline_smart(&mut self, lang: WebEditLanguage) -> Result<(), ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        if self.marked_range.is_some() {
            return self.insert_newline();
        }
        let nl = self.line_ending.default_newline().to_owned();
        if let Some(res) = compute_enter_edit(&self.snapshot, self.anchor, self.head, &nl, lang) {
            return self.apply_web_edit_result(res);
        }
        self.insert_newline()
    }

    pub fn backspace_smart(&mut self) -> Result<(), ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        if self.marked_range.is_some() {
            return self.backspace();
        }
        if let Some(res) = compute_backspace_pair_edit(&self.snapshot, self.anchor, self.head) {
            return self.apply_web_edit_result(res);
        }
        self.backspace()
    }

    pub fn toggle_comment(&mut self, lang: WebEditLanguage) -> Result<bool, ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        if self.marked_range.is_some() {
            return Ok(false);
        }
        if let Some(res) = compute_toggle_comment(&self.snapshot, self.anchor, self.head, lang) {
            self.apply_web_edit_result(res)?;
            return Ok(true);
        }
        Ok(false)
    }

    fn apply_web_edit_result(&mut self, result: WebEditResult) -> Result<(), ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        if result.edits.is_empty() {
            let _ = self.commit_provisional_if_active();
            self.marked_range = None;
            let next_anchor = self.snap_byte_to_boundary(result.next_anchor);
            let next_head = self.snap_byte_to_boundary(result.next_head);
            self.anchor = next_anchor;
            self.head = next_head;
            self.preferred_grapheme_col = None;
            return Ok(());
        }

        self.commit_provisional_if_active()?;
        let expected = self.history.revision();
        if result.edits.len() == 1 {
            let only = &result.edits[0];
            let edit = Edit {
                range: TextRange(only.range.clone()),
                replacement: only.replacement.clone(),
            };
            let next_rev = self.history.apply_transaction(expected, &[edit])?;
            self.marked_range = None;
            self.sync_snapshot();
            self.record_syntax_edit(
                expected.0,
                next_rev.0,
                only.range.clone(),
                &only.replacement,
            );
        } else {
            let mut sorted = result.edits;
            sorted.sort_by_key(|item| std::cmp::Reverse(item.range.start));
            let history_edits: Vec<Edit> = sorted
                .into_iter()
                .map(|item| Edit {
                    range: TextRange(item.range),
                    replacement: item.replacement,
                })
                .collect();
            let next_rev = self.history.apply_transaction(expected, &history_edits)?;
            self.marked_range = None;
            self.sync_snapshot();
            self.record_syntax_snapshot(next_rev.0);
        }

        let next_anchor = self.snap_byte_to_boundary(result.next_anchor.min(self.snapshot.len()));
        let next_head = self.snap_byte_to_boundary(result.next_head.min(self.snapshot.len()));
        self.anchor = next_anchor;
        self.head = next_head;
        self.preferred_grapheme_col = None;
        Ok(())
    }

    pub fn insert_tab(&mut self) -> Result<(), ServiceError> {
        self.insert_text("    ")
    }

    /// Maps a [`WebEditLanguage`] to its corresponding [`EmmetLanguage`], when supported.
    pub fn emmet_language_for_web(lang: WebEditLanguage) -> Option<EmmetLanguage> {
        match lang {
            WebEditLanguage::Html => Some(EmmetLanguage::Html),
            WebEditLanguage::Angular => Some(EmmetLanguage::Angular),
            WebEditLanguage::React => Some(EmmetLanguage::Jsx),
            WebEditLanguage::Css => Some(EmmetLanguage::Css),
            WebEditLanguage::Scss => Some(EmmetLanguage::Scss),
            WebEditLanguage::JavaScript
            | WebEditLanguage::TypeScript
            | WebEditLanguage::Rust
            | WebEditLanguage::Python
            | WebEditLanguage::Json
            | WebEditLanguage::Jsonc
            | WebEditLanguage::Yaml
            | WebEditLanguage::Toml
            | WebEditLanguage::Markdown
            | WebEditLanguage::Plain => None,
        }
    }

    /// Expands an Emmet abbreviation at the cursor (or advances to the next Emmet tab stop)
    /// when safe, falling back to a literal 4-space tab otherwise.
    ///
    /// Returns `Ok(true)` when Emmet handled the Tab (expansion or stop jump), or `Ok(false)`
    /// when a regular 4-space indent was inserted.
    pub fn insert_tab_smart(&mut self, lang: WebEditLanguage) -> Result<bool, ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        if self.has_active_ime() {
            self.insert_tab()?;
            return Ok(false);
        }
        if !self.selection_range().is_empty() {
            self.pending_emmet_stops.clear();
            self.insert_tab()?;
            return Ok(false);
        }
        if let Some(emmet_lang) = Self::emmet_language_for_web(lang) {
            if self.advance_pending_emmet_stop() {
                return Ok(true);
            }
            if self.expand_emmet_at_cursor(emmet_lang, None)? {
                return Ok(true);
            }
        }

        self.insert_tab()?;
        Ok(false)
    }

    /// Expands an explicit Emmet popup suggestion over the trailing abbreviation prefix at cursor
    /// as one atomic transaction.
    pub fn expand_emmet_selected(
        &mut self,
        lang: WebEditLanguage,
        abbr: &str,
    ) -> Result<bool, ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        if self.has_active_ime() || !self.selection_range().is_empty() {
            return Ok(false);
        }
        let Some(emmet_lang) = Self::emmet_language_for_web(lang) else {
            return Ok(false);
        };
        self.expand_emmet_at_cursor(emmet_lang, Some(abbr))
    }

    fn expand_emmet_at_cursor(
        &mut self,
        emmet_lang: EmmetLanguage,
        override_abbr: Option<&str>,
    ) -> Result<bool, ServiceError> {
        let pos = self.cursor_position();
        let line_start = self.lines[pos.line].content.start;
        let cursor_byte = self.head;
        let line_before = &self.snapshot[line_start..cursor_byte];
        let Some((rel_range, extracted)) = extract_abbreviation_at_cursor(line_before, emmet_lang)
        else {
            return Ok(false);
        };
        let abbr = override_abbr.unwrap_or(extracted);
        let base_indent: String = line_before
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let options = EmmetOptions {
            indent_unit: "    ".to_string(),
            base_indent,
            self_closing_slash: emmet_lang == EmmetLanguage::Jsx,
        };
        let Ok(mut expansion) = expand_abbreviation(abbr, emmet_lang, &options) else {
            return Ok(false);
        };

        if !options.base_indent.is_empty()
            && rel_range.start >= options.base_indent.len()
            && expansion.text.starts_with(&options.base_indent)
        {
            let trim = options.base_indent.len();
            expansion.text.drain(..trim);
            expansion.primary_cursor = expansion.primary_cursor.saturating_sub(trim);
            for stop in &mut expansion.tab_stops {
                *stop = stop.saturating_sub(trim);
            }
        }

        let (expanded_text, primary_cursor, tab_stops) = if self.line_ending == LineEnding::Crlf {
            remap_lf_to_crlf(
                &expansion.text,
                expansion.primary_cursor,
                &expansion.tab_stops,
            )
        } else {
            (
                expansion.text,
                expansion.primary_cursor,
                expansion.tab_stops,
            )
        };

        let doc_start = line_start + rel_range.start;
        let doc_end = cursor_byte;
        self.replace_range_bytes(doc_start..doc_end, &expanded_text)?;

        let new_len = self.snapshot.len();
        let next_cursor = (doc_start + primary_cursor).min(new_len);
        let snapped_cursor = if self.snapshot.is_char_boundary(next_cursor) {
            next_cursor
        } else {
            self.snap_byte_to_boundary(next_cursor)
        };
        self.set_cursor_byte(snapped_cursor, false);

        self.pending_emmet_start = doc_start;
        let doc_end_after = doc_start + expanded_text.len();
        self.pending_emmet_stops = tab_stops
            .into_iter()
            .filter_map(|rel| {
                let abs = doc_start + rel;
                (abs > snapped_cursor
                    && abs <= doc_end_after
                    && self.snapshot.is_char_boundary(abs))
                .then(|| PendingEmmetStop {
                    bytes_from_end: new_len - abs,
                    guard_suffix: self.snapshot[abs..].chars().take(8).collect(),
                })
            })
            .collect();
        Ok(true)
    }

    fn advance_pending_emmet_stop(&mut self) -> bool {
        let cur_len = self.snapshot.len();
        while !self.pending_emmet_stops.is_empty() {
            let next = self.pending_emmet_stops.remove(0);
            let Some(pos) = cur_len.checked_sub(next.bytes_from_end) else {
                self.pending_emmet_stops.clear();
                return false;
            };
            if pos >= self.pending_emmet_start
                && pos <= cur_len
                && self.snapshot.is_char_boundary(pos)
                && self.snapshot[pos..].starts_with(&next.guard_suffix)
                && pos > self.head
            {
                self.head = pos;
                self.anchor = pos;
                self.preferred_grapheme_col = None;
                return true;
            }
        }
        false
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
        if self.provisional.is_some() {
            self.cancel_provisional();
            return Ok(true);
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
        if self.provisional.is_some() {
            self.cancel_provisional();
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
        self.commit_provisional_if_active()?;
        self.replace_range_bytes_committed(range, replacement)
    }

    /// Atomically applies multiple verified non-overlapping UTF-8 byte edits in one undoable
    /// transaction. When `expected_revision` is provided, rejects stale document versions.
    pub fn replace_ranges_bytes(
        &mut self,
        expected_revision: Option<Revision>,
        mut replacements: Vec<(Range<usize>, String)>,
    ) -> Result<usize, ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        self.commit_provisional_if_active()?;
        let actual = self.history.revision();
        if let Some(expected) = expected_revision
            && actual != expected
        {
            return Err(ServiceError::StaleRevision { actual });
        }
        if replacements.is_empty() {
            return Ok(0);
        }
        for (range, _) in &replacements {
            if !self.validate_utf8_range(range) {
                return Err(ServiceError::InvalidRange);
            }
        }
        replacements.sort_by(|(a, _), (b, _)| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));
        for pair in replacements.windows(2) {
            if pair[0].0.end > pair[1].0.start {
                return Err(ServiceError::InvalidRange);
            }
        }
        replacements.reverse();
        let edits: Vec<Edit> = replacements
            .iter()
            .map(|(range, replacement)| Edit {
                range: TextRange(range.clone()),
                replacement: replacement.clone(),
            })
            .collect();
        let next_rev = self.history.apply_transaction(actual, &edits)?;
        self.marked_range = None;
        self.provisional = None;
        self.sync_snapshot();
        self.clamp_selection();
        self.record_syntax_snapshot(next_rev.0);
        Ok(edits.len())
    }

    fn replace_range_bytes_committed(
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
        self.provisional = None;
        self.sync_snapshot();
        self.record_syntax_edit(expected.0, next_rev.0, range, replacement);
        let next_pos = (start + replacement.len()).min(self.snapshot.len());
        let snapped = self.snap_byte_to_boundary(next_pos);
        self.anchor = snapped;
        self.head = snapped;
        self.preferred_grapheme_col = None;
        Ok(())
    }

    /// Returns `true` while an IME composition or provisional edit is active.
    pub fn has_active_ime(&self) -> bool {
        self.marked_range.is_some() || self.provisional.is_some()
    }

    /// Applies an external formatter edit in a single undoable transaction after checking
    /// revision, read-only state, and absence of active IME composition, preserving cursor and
    /// selection line/column as closely as possible.
    pub fn apply_format_edit(
        &mut self,
        expected_revision: Revision,
        edit: Edit,
    ) -> Result<bool, ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        if self.has_active_ime() {
            return Err(ServiceError::Cancelled);
        }
        let actual = self.history.revision();
        if actual != expected_revision {
            return Err(ServiceError::StaleRevision { actual });
        }
        let range = &edit.range.0;
        if range.start > range.end
            || range.end > self.snapshot.len()
            || !self.snapshot.is_char_boundary(range.start)
            || !self.snapshot.is_char_boundary(range.end)
        {
            return Err(ServiceError::InvalidRange);
        }
        if self.snapshot.get(range.clone()) == Some(edit.replacement.as_str()) {
            return Ok(false);
        }

        let old_anchor = self.line_col_at_byte(self.anchor);
        let old_head = self.line_col_at_byte(self.head);
        let next_rev = self.history.apply_transaction(expected_revision, &[edit])?;
        self.pending_emmet_stops.clear();
        self.marked_range = None;
        self.provisional = None;
        self.sync_snapshot();
        self.anchor = self.byte_at_line_col(old_anchor.0, old_anchor.1);
        self.head = self.byte_at_line_col(old_head.0, old_head.1);
        self.clamp_selection();
        self.preferred_grapheme_col = None;
        self.record_syntax_snapshot(next_rev.0);
        Ok(true)
    }

    fn line_col_at_byte(&self, byte: usize) -> (usize, usize) {
        let clamped = self.snap_byte_to_boundary(byte);
        let prefix = &self.snapshot[..clamped];
        let line_idx = prefix.bytes().filter(|&b| b == b'\n').count();
        let line_start = prefix.rfind('\n').map(|i| i + 1).unwrap_or(0);
        let col = self.snapshot[line_start..clamped].chars().count();
        (line_idx, col)
    }

    fn byte_at_line_col(&self, line_idx: usize, col: usize) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let target_line = line_idx.min(self.lines.len().saturating_sub(1));
        let span = &self.lines[target_line];
        let content = &self.snapshot[span.content.clone()];
        let mut offset = 0usize;
        for (idx, ch) in content.chars().enumerate() {
            if idx >= col {
                break;
            }
            offset += ch.len_utf8();
        }
        self.snap_byte_to_boundary(span.content.start + offset)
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
        let _ = self.commit_provisional_if_active();
        self.marked_range = None;
    }

    pub fn replace_text_utf16(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
    ) -> Result<(), ServiceError> {
        if self.read_only {
            return Err(ServiceError::UnsupportedContent);
        }
        if let Some(prov) = self.provisional.take() {
            if let Some(r) = range_utf16 {
                let range = self.range_from_utf16(&r);
                if Some(range.clone()) == self.marked_range {
                    self.marked_range = None;
                    self.sync_snapshot();
                    return self.replace_range_bytes_committed(prov.origin_range, new_text);
                }
                self.provisional = Some(prov);
                self.commit_provisional_if_active()?;
                let committed_range = self.range_from_utf16(&r);
                return self.replace_range_bytes_committed(committed_range, new_text);
            }
            self.marked_range = None;
            self.sync_snapshot();
            return self.replace_range_bytes_committed(prov.origin_range, new_text);
        }

        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selection_range());
        self.replace_range_bytes_committed(range, new_text)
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
        if let Some(r) = range_utf16 {
            if let Some(prov) = self.provisional.take() {
                let range = self.range_from_utf16(&r);
                if Some(range.clone()) == self.marked_range {
                    if new_text.is_empty() {
                        self.provisional = Some(prov);
                        self.cancel_provisional();
                        return Ok(());
                    }
                    return self.apply_provisional_text(prov, new_text, new_selected_range_utf16);
                }
                self.provisional = Some(prov);
                self.commit_provisional_if_active()?;
            }
            let range = self.range_from_utf16(&r);
            if new_text.is_empty() {
                if range.is_empty() {
                    self.marked_range = None;
                    return Ok(());
                }
                return self.replace_range_bytes_committed(range, "");
            }
            let prov = ProvisionalComposition {
                origin_anchor: self.anchor,
                origin_head: self.head,
                origin_range: range,
            };
            return self.apply_provisional_text(prov, new_text, new_selected_range_utf16);
        }

        if let Some(prov) = self.provisional.take() {
            if new_text.is_empty() {
                self.provisional = Some(prov);
                self.cancel_provisional();
                return Ok(());
            }
            return self.apply_provisional_text(prov, new_text, new_selected_range_utf16);
        }

        if new_text.is_empty() {
            self.marked_range = None;
            return Ok(());
        }
        let prov = ProvisionalComposition {
            origin_anchor: self.anchor,
            origin_head: self.head,
            origin_range: self.selection_range(),
        };
        self.apply_provisional_text(prov, new_text, new_selected_range_utf16)
    }

    fn apply_provisional_text(
        &mut self,
        origin: ProvisionalComposition,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
    ) -> Result<(), ServiceError> {
        self.sync_snapshot();
        let range = origin.origin_range.clone();
        if range.start > range.end {
            return Err(ServiceError::InvalidRange);
        }
        self.position_in_snapshot(range.start)?;
        self.position_in_snapshot(range.end)?;

        let start = range.start;
        self.snapshot.replace_range(range, new_text);
        self.rebuild_line_index();
        self.marked_range = Some(start..start + new_text.len());
        self.provisional = Some(origin);
        if let Some(rel_utf16) = new_selected_range_utf16 {
            let rel_start =
                self.utf8_offset_from_utf16(self.utf16_offset_from_utf8(start) + rel_utf16.start);
            let rel_end =
                self.utf8_offset_from_utf16(self.utf16_offset_from_utf8(start) + rel_utf16.end);
            self.anchor = rel_start;
            self.head = rel_end;
        } else {
            let end = start + new_text.len();
            self.anchor = end;
            self.head = end;
        }
        self.preferred_grapheme_col = None;
        Ok(())
    }

    fn cancel_provisional(&mut self) {
        if let Some(prov) = self.provisional.take() {
            self.marked_range = None;
            self.sync_snapshot();
            self.anchor = self.snap_byte_to_boundary(prov.origin_anchor);
            self.head = self.snap_byte_to_boundary(prov.origin_head);
            self.preferred_grapheme_col = None;
        }
    }

    fn commit_provisional_if_active(&mut self) -> Result<(), ServiceError> {
        if let Some(prov) = self.provisional.take() {
            if let Some(marked) = self.marked_range.take() {
                let committed = self.snapshot[marked].to_owned();
                self.sync_snapshot();
                self.replace_range_bytes_committed(prov.origin_range, &committed)?;
            } else {
                self.sync_snapshot();
            }
        }
        Ok(())
    }

    fn position_in_snapshot(&self, byte: usize) -> Result<Position, ServiceError> {
        if byte > self.snapshot.len() || !self.snapshot.is_char_boundary(byte) {
            return Err(ServiceError::InvalidRange);
        }
        let idx = self
            .lines
            .partition_point(|span| span.full_end <= byte)
            .min(self.lines.len().saturating_sub(1));
        let span = &self.lines[idx];
        if byte < span.content.start || byte > span.content.end {
            return Err(ServiceError::InvalidRange);
        }
        Ok(Position {
            line: idx,
            byte_column: byte - span.content.start,
        })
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
        let pos = self.position_in_snapshot(offset).unwrap_or(Position {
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
        let pos = self.position_in_snapshot(offset).unwrap_or(Position {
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
        if self.position_in_snapshot(target).is_err() && target > 0 {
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

fn remap_lf_to_crlf(
    text: &str,
    primary_cursor: usize,
    tab_stops: &[usize],
) -> (String, usize, Vec<usize>) {
    fn lf_before(s: &str, byte_idx: usize) -> usize {
        s[..byte_idx.min(s.len())]
            .bytes()
            .filter(|&b| b == b'\n')
            .count()
    }
    let mapped_cursor = primary_cursor + lf_before(text, primary_cursor);
    let mapped_stops = tab_stops.iter().map(|&s| s + lf_before(text, s)).collect();
    (text.replace('\n', "\r\n"), mapped_cursor, mapped_stops)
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

    #[test]
    fn angular_template_interpolations_blocks_and_tags_undo_atomically() {
        let mut ed = EditorModel::from_text("@if (show) ");
        ed.set_cursor_byte(ed.text().len(), false);

        // Auto-close { } on @if block and expand with Enter.
        ed.insert_typed_char_smart("{", WebEditLanguage::Angular)
            .unwrap();
        assert_eq!(ed.text(), "@if (show) {}");
        ed.insert_newline_smart(WebEditLanguage::Angular).unwrap();
        assert_eq!(ed.text(), "@if (show) {\n    \n}");

        // Type Angular component tag and interpolation {{ title }}.
        ed.insert_typed_char_smart("<", WebEditLanguage::Angular)
            .unwrap();
        ed.insert_text("app-hero").unwrap();
        ed.insert_typed_char_smart(">", WebEditLanguage::Angular)
            .unwrap();
        assert_eq!(ed.text(), "@if (show) {\n    <app-hero></app-hero>\n}");

        ed.insert_typed_char_smart("{", WebEditLanguage::Angular)
            .unwrap();
        ed.insert_typed_char_smart("{", WebEditLanguage::Angular)
            .unwrap();
        ed.insert_text(" title ").unwrap();
        assert_eq!(
            ed.text(),
            "@if (show) {\n    <app-hero>{{ title }}</app-hero>\n}"
        );

        // Ctrl+Z undoes the last edit step cleanly.
        assert!(ed.undo().unwrap());
        assert_eq!(ed.text(), "@if (show) {\n    <app-hero>{{}}</app-hero>\n}");
    }

    #[test]
    fn angular_for_block_and_ctrl_slash_comment_preserve_selection_unicode_and_crlf() {
        let initial =
            "    @for (item of items; track item.id) {\r\n        <span>áé 🚀</span>\r\n    }";
        let mut ed = EditorModel::from_text(initial);
        let anchor = "    @for".len();
        let head = initial.len();
        ed.set_cursor_byte(anchor, false);
        ed.set_cursor_byte(head, true);
        let original_selected = ed.selected_text().unwrap().to_owned();

        assert!(ed.toggle_comment(WebEditLanguage::Angular).unwrap());
        assert_eq!(
            ed.text(),
            "    <!-- @for (item of items; track item.id) {\r\n        <span>áé 🚀</span>\r\n    } -->"
        );
        // Inner selected slice remains preserved across comment toggle.
        assert_eq!(ed.selected_text(), Some(original_selected.as_str()));

        // Toggle back restores exact text and CRLF line endings.
        assert!(ed.toggle_comment(WebEditLanguage::Angular).unwrap());
        assert_eq!(ed.text(), initial);
        assert_eq!(ed.selected_text(), Some(original_selected.as_str()));

        // Single Ctrl+Z reverts the uncomment back to commented state.
        assert!(ed.undo().unwrap());
        assert_eq!(
            ed.text(),
            "    <!-- @for (item of items; track item.id) {\r\n        <span>áé 🚀</span>\r\n    } -->"
        );
    }

    #[test]
    fn web_editing_guards_active_ime_composition_and_pairs_backspace() {
        let mut ed = EditorModel::from_text("<div>");
        ed.set_cursor_byte(5, false);
        ed.replace_and_mark_text_utf16(None, "漢", None).unwrap();
        assert!(ed.marked_range().is_some());

        // During IME composition, smart char / newline / comment toggle do not auto-pair or mutate comments.
        ed.insert_typed_char_smart("(", WebEditLanguage::Html)
            .unwrap();
        assert_eq!(ed.text(), "<div>漢(");

        ed.replace_and_mark_text_utf16(None, "字", None).unwrap();
        assert!(ed.marked_range().is_some());
        assert!(!ed.toggle_comment(WebEditLanguage::Html).unwrap());
        assert_eq!(ed.text(), "<div>漢(字");
        assert!(ed.marked_range().is_some());

        // Clear composition and verify empty pair backspace.
        let mut pair_ed = EditorModel::from_text("");
        pair_ed
            .insert_typed_char_smart("(", WebEditLanguage::JavaScript)
            .unwrap();
        assert_eq!(pair_ed.text(), "()");
        pair_ed.backspace_smart().unwrap();
        assert_eq!(pair_ed.text(), "");
    }

    #[test]
    fn literal_closing_in_string_empty_block_comments_and_modern_angular_app_html() {
        // 1. Typing ')' inside a string literal inserts ')' instead of jumping over existing ')'.
        let mut str_ed = EditorModel::from_text("const msg = \"á)\";");
        str_ed.set_cursor_byte("const msg = \"á".len(), false);
        str_ed
            .insert_typed_char_smart(")", WebEditLanguage::TypeScript)
            .unwrap();
        assert_eq!(str_ed.text(), "const msg = \"á))\";");
        assert!(str_ed.undo().unwrap());
        assert_eq!(str_ed.text(), "const msg = \"á)\";");

        // 2. Empty and whitespace-only block comments in HTML, modern Angular app.html, and CSS
        //    keep valid delimiter order, CRLF, and single-transaction Ctrl+Z.
        let app_html_lang =
            WebEditLanguage::from_path(Some(std::path::Path::new("src/app/app.html")));
        for (lang, initial, expected) in [
            (WebEditLanguage::Html, "\r\n", "<!--  -->\r\n"),
            (app_html_lang, "    \r\n", "    <!--  -->\r\n"),
            (WebEditLanguage::Css, "  \r\n", "  /*  */\r\n"),
        ] {
            let mut comment_ed = EditorModel::from_text(initial);
            let line_end = initial.find("\r\n").unwrap();
            comment_ed.set_cursor_byte(line_end, false);
            assert!(comment_ed.toggle_comment(lang).unwrap());
            assert_eq!(comment_ed.text(), expected);
            assert!(comment_ed.undo().unwrap());
            assert_eq!(comment_ed.text(), initial);
        }

        // 3. Modern Angular template (app.html) full flow with @for, Unicode, CRLF, and IME guard.
        let mut ang_ed = EditorModel::from_text("@for (u of users; track u.id) {}");
        ang_ed.set_cursor_byte(ang_ed.len_bytes() - 1, false);
        ang_ed.insert_newline_smart(app_html_lang).unwrap();
        assert_eq!(ang_ed.text(), "@for (u of users; track u.id) {\n    \n}");
        ang_ed.insert_typed_char_smart("<", app_html_lang).unwrap();
        ang_ed.insert_text("app-badge").unwrap();
        ang_ed.insert_typed_char_smart(">", app_html_lang).unwrap();
        assert_eq!(
            ang_ed.text(),
            "@for (u of users; track u.id) {\n    <app-badge></app-badge>\n}"
        );
    }

    #[test]
    fn provisional_ime_cancel_preserves_emoji_selection_and_undo_redo_stacks() {
        // 1. Atomic confirm undo & redo for multi-step IME and dead-key composition.
        let mut ed = EditorModel::from_text("a🚀b");
        ed.set_cursor_byte("a🚀".len(), false);
        ed.replace_and_mark_text_utf16(None, "漢", None).unwrap();
        assert_eq!(ed.text(), "a🚀漢b");
        assert!(!ed.is_dirty());
        ed.replace_and_mark_text_utf16(None, "漢字", None).unwrap();
        assert_eq!(ed.text(), "a🚀漢字b");
        ed.replace_text_utf16(None, "漢字").unwrap();
        assert_eq!(ed.text(), "a🚀漢字b");
        assert!(ed.is_dirty());
        assert!(ed.undo().unwrap());
        assert_eq!(ed.text(), "a🚀b");
        assert!(ed.redo().unwrap());
        assert_eq!(ed.text(), "a🚀漢字b");

        // 2. Cancelling over an existing emoji selection restores exact text and selection range.
        let mut sel_ed = EditorModel::from_text("a🚀b");
        sel_ed.set_cursor_byte(1, false);
        sel_ed.set_cursor_byte(5, true);
        assert_eq!(sel_ed.selection_range(), 1..5);
        sel_ed
            .replace_and_mark_text_utf16(None, "漢", None)
            .unwrap();
        assert_eq!(sel_ed.text(), "a漢b");
        sel_ed.replace_and_mark_text_utf16(None, "", None).unwrap();
        assert!(sel_ed.marked_range().is_none());
        assert_eq!(sel_ed.text(), "a🚀b");
        assert_eq!(sel_ed.selection_range(), 1..5);
        assert!(!sel_ed.undo().unwrap());
        assert!(!sel_ed.redo().unwrap());

        // 3. Empty redo stack remains empty after cancel.
        let mut empty_redo = EditorModel::from_text("ab");
        empty_redo.set_cursor_byte(1, false);
        empty_redo
            .replace_and_mark_text_utf16(None, "漢", None)
            .unwrap();
        empty_redo
            .replace_and_mark_text_utf16(None, "", None)
            .unwrap();
        assert!(!empty_redo.redo().unwrap());
        assert_eq!(empty_redo.text(), "ab");

        // 4. Prior redo stack and prior undo stack are both preserved when cancelling composition.
        let mut prior_redo = EditorModel::from_text("ab");
        prior_redo.set_cursor_byte(1, false);
        prior_redo.insert_text("X").unwrap();
        assert_eq!(prior_redo.text(), "aXb");
        assert!(prior_redo.undo().unwrap());
        assert_eq!(prior_redo.text(), "ab");
        prior_redo.set_cursor_byte(1, false);
        prior_redo
            .replace_and_mark_text_utf16(None, "漢", None)
            .unwrap();
        assert_eq!(prior_redo.text(), "a漢b");
        prior_redo
            .replace_and_mark_text_utf16(None, "", None)
            .unwrap();
        assert_eq!(prior_redo.text(), "ab");
        assert!(prior_redo.redo().unwrap());
        assert_eq!(prior_redo.text(), "aXb");

        // 5. Prior undo remains intact after cancel.
        prior_redo.set_cursor_byte(2, false);
        prior_redo
            .replace_and_mark_text_utf16(None, "漢", None)
            .unwrap();
        prior_redo
            .replace_and_mark_text_utf16(None, "", None)
            .unwrap();
        assert_eq!(prior_redo.text(), "aXb");
        assert!(prior_redo.undo().unwrap());
        assert_eq!(prior_redo.text(), "ab");
    }

    #[test]
    fn emmet_tab_expands_positions_cursor_handles_crlf_ime_and_atomic_undo() {
        let mut html = EditorModel::from_text("    ul>li.item$*2");
        html.set_cursor_byte(html.len_bytes(), false);
        assert!(html.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert_eq!(
            html.text(),
            "    <ul>\n        <li class=\"item1\"></li>\n        <li class=\"item2\"></li>\n    </ul>"
        );
        assert_eq!(
            html.cursor_byte(),
            "    <ul>\n        <li class=\"item1\">".len()
        );
        assert!(html.undo().unwrap());
        assert_eq!(html.text(), "    ul>li.item$*2");

        // Tab-stop progression (`a` -> href -> inside </a> -> normal spaces).
        let mut link = EditorModel::from_text("a");
        link.set_cursor_byte(1, false);
        assert!(link.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert_eq!(link.text(), "<a href=\"\"></a>");
        assert_eq!(link.cursor_byte(), "<a href=\"".len());
        link.insert_text("https://nexo.dev").unwrap();
        assert!(link.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert_eq!(link.cursor_byte(), "<a href=\"https://nexo.dev\">".len());
        assert!(!link.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert_eq!(link.text(), "<a href=\"https://nexo.dev\">    </a>");

        // Angular control-flow shortcut respects base indent without doubling it.
        let mut ang = EditorModel::from_text("    ngfor");
        ang.set_cursor_byte(ang.len_bytes(), false);
        assert!(ang.insert_tab_smart(WebEditLanguage::Angular).unwrap());
        assert_eq!(
            ang.text(),
            "    @for (item of items; track item.id) {\n        \n    }"
        );
        assert_eq!(
            ang.cursor_byte(),
            "    @for (item of items; track item.id) {\n        ".len()
        );

        // CRLF preservation + cursor remapping.
        let mut crlf = EditorModel::from_text("<div>\r\n    p\r\n</div>");
        crlf.set_cursor_byte("<div>\r\n    p".len(), false);
        assert!(crlf.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert_eq!(crlf.text(), "<div>\r\n    <p></p>\r\n</div>");
        assert_eq!(crlf.cursor_byte(), "<div>\r\n    <p>".len());

        let mut crlf_list = EditorModel::from_text("\r\nul>li");
        crlf_list.set_cursor_byte("\r\nul>li".len(), false);
        assert!(crlf_list.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert_eq!(crlf_list.text(), "\r\n<ul>\r\n    <li></li>\r\n</ul>");
        assert_eq!(crlf_list.cursor_byte(), "\r\n<ul>\r\n    <li>".len());

        // React JSX emits className and self-closing void tags; CSS/SCSS expand properties.
        let mut jsx = EditorModel::from_text("img.hero");
        jsx.set_cursor_byte(jsx.len_bytes(), false);
        assert!(jsx.insert_tab_smart(WebEditLanguage::React).unwrap());
        assert_eq!(jsx.text(), "<img className=\"hero\" src=\"\" alt=\"\" />");

        let mut css = EditorModel::from_text("df");
        css.set_cursor_byte(2, false);
        assert!(css.insert_tab_smart(WebEditLanguage::Css).unwrap());
        assert_eq!(css.text(), "display: flex;");

        let mut scss = EditorModel::from_text("p10-20");
        scss.set_cursor_byte(6, false);
        assert!(scss.insert_tab_smart(WebEditLanguage::Scss).unwrap());
        assert_eq!(scss.text(), "padding: 10px 20px;");

        // Active IME composition blocks Emmet expansion and falls back to plain tab.
        let mut ime = EditorModel::from_text("");
        ime.replace_and_mark_text_utf16(None, "div", None).unwrap();
        assert!(!ime.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert_eq!(ime.text(), "div    ");

        // Plain TS / non-empty selection fallback to literal 4-space tab.
        let mut ts = EditorModel::from_text("div");
        ts.set_cursor_byte(3, false);
        assert!(!ts.insert_tab_smart(WebEditLanguage::TypeScript).unwrap());
        assert_eq!(ts.text(), "div    ");

        let mut sel = EditorModel::from_text("div");
        sel.set_cursor_byte(0, false);
        sel.set_cursor_byte(3, true);
        assert!(!sel.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert_eq!(sel.text(), "    ");

        // HTML5 `!` boilerplate places cursor inside `<body>` and reverts atomically.
        let mut doc = EditorModel::from_text("!");
        doc.set_cursor_byte(1, false);
        assert!(doc.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert!(doc.text().contains("<!DOCTYPE html>"));
        assert!(doc.text().contains("<body>\n    \n</body>"));
        assert_eq!(
            &doc.text()[doc.cursor_byte()..doc.cursor_byte() + "\n</body>".len()],
            "\n</body>"
        );
        assert!(doc.undo().unwrap());
        assert_eq!(doc.text(), "!");
    }

    #[test]
    fn emmet_tabs_keep_utf8_boundaries_and_invalidate_after_formatting() {
        let abbreviation = "a+div{🚀🚀🚀🚀}";
        let mut unicode = EditorModel::from_text(abbreviation);
        unicode.set_cursor_byte(abbreviation.len(), false);
        assert!(unicode.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert_eq!(unicode.text(), "<a href=\"\"></a>\n<div>🚀🚀🚀🚀</div>");
        assert!(unicode.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert_eq!(unicode.cursor_byte(), "<a href=\"\">".len());
        assert!(unicode.undo().unwrap());
        assert_eq!(unicode.text(), abbreviation);

        let mut list = EditorModel::from_text("ul>li*2");
        list.set_cursor_byte(list.len_bytes(), false);
        assert!(list.insert_tab_smart(WebEditLanguage::Html).unwrap());
        list.insert_text("span").unwrap();
        assert!(list.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert!(list.text().contains("<li>span</li>"));
        assert_eq!(list.cursor_byte(), list.text().rfind("</li>").unwrap());

        let mut link = EditorModel::from_text("a");
        link.set_cursor_byte(1, false);
        assert!(link.insert_tab_smart(WebEditLanguage::Html).unwrap());
        assert!(!link.pending_emmet_stops.is_empty());
        let revision = link.revision();
        let end = link.len_bytes();
        assert!(
            link.apply_format_edit(
                revision,
                Edit {
                    range: TextRange(end..end),
                    replacement: "\n".into(),
                }
            )
            .unwrap()
        );
        assert!(link.pending_emmet_stops.is_empty());
    }
}
