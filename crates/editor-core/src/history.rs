use std::collections::VecDeque;

use nexo_contracts::{Edit, Revision, ServiceError};

use crate::DocumentBuffer;

const HISTORY_LIMIT: usize = 128;

/// A revisioned document with grouped undo and redo.
/// Rope clones share unchanged text with the live buffer.
pub struct EditHistory {
    current: DocumentBuffer,
    saved: DocumentBuffer,
    revision: Revision,
    undo: VecDeque<DocumentBuffer>,
    redo: Vec<DocumentBuffer>,
}

impl EditHistory {
    pub fn new(buffer: DocumentBuffer) -> Self {
        Self {
            saved: buffer.clone(),
            current: buffer,
            revision: Revision(0),
            undo: VecDeque::new(),
            redo: Vec::new(),
        }
    }

    pub fn buffer(&self) -> &DocumentBuffer {
        &self.current
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        !self.current.text.is_instance(&self.saved.text) && self.current.text != self.saved.text
    }

    /// Call after successfully saving the indicated document revision.
    pub fn mark_saved(&mut self, expected: Revision) -> Result<(), ServiceError> {
        self.expect_revision(expected)?;
        self.saved = self.current.clone();
        Ok(())
    }

    /// Apply edits in order. Each range addresses the intermediate buffer
    /// produced by earlier edits in the same transaction. Any invalid edit
    /// rejects the entire transaction, including its undo entry.
    pub fn apply_transaction(
        &mut self,
        expected: Revision,
        edits: &[Edit],
    ) -> Result<Revision, ServiceError> {
        self.expect_revision(expected)?;
        let mut next = self.current.clone();
        let mut changed = false;
        for edit in edits {
            let range = &edit.range.0;
            if range.start > range.end {
                return Err(ServiceError::InvalidRange);
            }
            next.position(range.start)?;
            next.position(range.end)?;
            let start = next.text.byte_to_char(range.start);
            let end = next.text.byte_to_char(range.end);
            if next
                .text
                .slice(start..end)
                .chars()
                .eq(edit.replacement.chars())
            {
                continue;
            }
            next.text.remove(start..end);
            next.text.insert(start, &edit.replacement);
            changed = true;
        }
        if changed && next.text != self.current.text {
            self.advance_revision()?;
            let previous = std::mem::replace(&mut self.current, next);
            self.push_undo(previous);
            self.redo.clear();
        }
        Ok(self.revision)
    }

    pub fn undo(&mut self) -> Result<bool, ServiceError> {
        if self.undo.is_empty() {
            return Ok(false);
        }
        self.advance_revision()?;
        let previous = self.undo.pop_back().expect("undo entry checked");
        self.redo
            .push(std::mem::replace(&mut self.current, previous));
        Ok(true)
    }

    pub fn redo(&mut self) -> Result<bool, ServiceError> {
        if self.redo.is_empty() {
            return Ok(false);
        }
        self.advance_revision()?;
        let next = self.redo.pop().expect("redo entry checked");
        let previous = std::mem::replace(&mut self.current, next);
        self.push_undo(previous);
        Ok(true)
    }

    fn push_undo(&mut self, previous: DocumentBuffer) {
        if self.undo.len() == HISTORY_LIMIT {
            self.undo.pop_front();
        }
        self.undo.push_back(previous);
    }

    fn advance_revision(&mut self) -> Result<(), ServiceError> {
        self.revision.0 = self
            .revision
            .0
            .checked_add(1)
            .ok_or(ServiceError::ResourceLimit)?;
        Ok(())
    }

    fn expect_revision(&self, expected: Revision) -> Result<(), ServiceError> {
        if self.revision != expected {
            return Err(ServiceError::StaleRevision {
                actual: self.revision,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_contracts::TextRange;

    fn edit(start: usize, end: usize, replacement: &str) -> Edit {
        Edit {
            range: TextRange(start..end),
            replacement: replacement.to_owned(),
        }
    }

    fn text(history: &EditHistory) -> String {
        let mut bytes = Vec::new();
        history.buffer().write_to(&mut bytes).unwrap();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn grouped_edits_undo_and_redo_as_a_single_revision() {
        let mut history = EditHistory::new(DocumentBuffer::new("é\r\nb"));
        assert_eq!(
            history.apply_transaction(Revision(0), &[edit(0, 2, "🚀"), edit(6, 7, "c")]),
            Ok(Revision(1))
        );
        assert_eq!(text(&history), "🚀\r\nc");
        assert!(history.is_dirty());
        assert_eq!(history.undo(), Ok(true));
        assert_eq!(history.undo(), Ok(false));
        assert_eq!(text(&history), "é\r\nb");
        assert!(!history.is_dirty());
        assert_eq!(history.redo(), Ok(true));
        assert_eq!(history.revision(), Revision(3));
        assert_eq!(text(&history), "🚀\r\nc");
    }

    #[test]
    fn invalid_second_edit_rolls_back_and_preserves_redo() {
        let mut history = EditHistory::new(DocumentBuffer::new("abc"));
        history
            .apply_transaction(Revision(0), &[edit(0, 1, "x")])
            .unwrap();
        history.undo().unwrap();
        assert_eq!(
            history.apply_transaction(Revision(2), &[edit(0, 1, "é"), edit(1, 2, "x")]),
            Err(ServiceError::InvalidRange)
        );
        assert_eq!(history.revision(), Revision(2));
        assert_eq!(text(&history), "abc");
        assert_eq!(history.redo(), Ok(true));
        assert_eq!(text(&history), "xbc");
    }

    #[test]
    fn saved_revision_tracks_content_across_undo_and_redo() {
        let mut history = EditHistory::new(DocumentBuffer::new("a"));
        history
            .apply_transaction(Revision(0), &[edit(0, 1, "b")])
            .unwrap();
        assert_eq!(
            history.mark_saved(Revision(0)),
            Err(ServiceError::StaleRevision {
                actual: Revision(1)
            })
        );
        history.mark_saved(Revision(1)).unwrap();
        history.undo().unwrap();
        assert!(history.is_dirty());
        history.redo().unwrap();
        assert!(!history.is_dirty());
        history.undo().unwrap();
        history
            .apply_transaction(Revision(4), &[edit(0, 1, "b")])
            .unwrap();
        assert!(!history.is_dirty());
        assert_eq!(history.redo(), Ok(false));
    }

    #[test]
    fn net_noop_keeps_revision_and_history() {
        let mut history = EditHistory::new(DocumentBuffer::new("a"));
        assert_eq!(
            history.apply_transaction(Revision(0), &[edit(0, 1, "b"), edit(0, 1, "a")]),
            Ok(Revision(0))
        );
        assert_eq!(history.undo(), Ok(false));
    }
}
