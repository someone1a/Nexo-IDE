//! UTF-8 document storage and position mapping independent of the UI.

mod history;

pub mod syntax;

pub use history::EditHistory;

use std::io::{self, Write};

use nexo_contracts::{ServiceError, TextRange};
use ropey::Rope;

/// A zero-based line and UTF-8 byte column within its content.
/// A line's end position precedes its LF or CRLF terminator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    pub line: usize,
    pub byte_column: usize,
}

/// A selection preserves direction for keyboard extension and cursor placement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Selection {
    anchor: usize,
    head: usize,
}

impl Selection {
    pub fn anchor(self) -> usize {
        self.anchor
    }

    pub fn head(self) -> usize {
        self.head
    }

    pub fn range(self) -> TextRange {
        TextRange(self.anchor.min(self.head)..self.anchor.max(self.head))
    }
}

/// A UTF-8 document buffer that preserves the source line endings.
#[derive(Clone, Debug)]
pub struct DocumentBuffer {
    text: Rope,
}

impl DocumentBuffer {
    pub fn new(text: &str) -> Self {
        Self {
            text: Rope::from_str(text),
        }
    }

    pub fn from_utf8(bytes: &[u8]) -> Result<Self, ServiceError> {
        let text = std::str::from_utf8(bytes).map_err(|_| ServiceError::UnsupportedContent)?;
        Ok(Self::new(text))
    }

    pub fn len_bytes(&self) -> usize {
        self.text.len_bytes()
    }

    /// Shares the current text chunks with the syntax worker.
    pub fn syntax_snapshot(&self) -> Rope {
        self.text.clone()
    }

    pub fn line_count(&self) -> usize {
        self.text.len_lines()
    }

    /// A final terminator creates an empty last line.
    pub fn position(&self, byte: usize) -> Result<Position, ServiceError> {
        let line = self
            .text
            .try_byte_to_line(byte)
            .map_err(|_| ServiceError::InvalidRange)?;
        let position = Position {
            line,
            byte_column: byte - self.text.line_to_byte(line),
        };
        self.byte_offset(position)?;
        Ok(position)
    }

    /// Reject offsets inside a UTF-8 scalar or between CR and LF.
    pub fn byte_offset(&self, position: Position) -> Result<usize, ServiceError> {
        let line = self
            .text
            .get_line(position.line)
            .ok_or(ServiceError::InvalidRange)?;
        let start = self.text.line_to_byte(position.line);
        let mut content_len = line.len_bytes();
        if content_len > 0 && line.get_byte(content_len - 1) == Some(b'\n') {
            content_len -= 1;
            if content_len > 0 && line.get_byte(content_len - 1) == Some(b'\r') {
                content_len -= 1;
            }
        }
        if position.byte_column > content_len {
            return Err(ServiceError::InvalidRange);
        }
        let byte = start + position.byte_column;
        if self.text.char_to_byte(self.text.byte_to_char(byte)) != byte {
            return Err(ServiceError::InvalidRange);
        }
        Ok(byte)
    }

    pub fn selection(&self, anchor: usize, head: usize) -> Result<Selection, ServiceError> {
        self.position(anchor)?;
        self.position(head)?;
        Ok(Selection { anchor, head })
    }

    /// Export the original bytes without allocating a second full document.
    pub fn write_to(&self, writer: impl Write) -> io::Result<()> {
        self.text.write_to(writer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_document_has_one_line_and_a_cursor_at_zero() {
        let doc = DocumentBuffer::new("");
        assert_eq!(doc.len_bytes(), 0);
        assert_eq!(doc.line_count(), 1);
        assert_eq!(
            doc.position(0),
            Ok(Position {
                line: 0,
                byte_column: 0
            })
        );
        assert_eq!(doc.selection(0, 0).unwrap().range(), TextRange(0..0));
        assert_eq!(doc.position(1), Err(ServiceError::InvalidRange));
    }

    #[test]
    fn utf8_offsets_round_trip_and_reject_interior_bytes() {
        let doc = DocumentBuffer::new("é🚀\n中");
        for byte in [0, 2, 6, 7, 10] {
            assert_eq!(doc.byte_offset(doc.position(byte).unwrap()), Ok(byte));
        }
        for byte in [1, 3, 4, 5, 8, 9, 11] {
            assert_eq!(doc.position(byte), Err(ServiceError::InvalidRange));
        }
        assert!(matches!(
            DocumentBuffer::from_utf8(&[0xff]),
            Err(ServiceError::UnsupportedContent)
        ));
    }

    #[test]
    fn preserves_mixed_line_endings_and_rejects_half_a_crlf() {
        let source = b"a\r\nb\nc\r";
        let doc = DocumentBuffer::from_utf8(source).unwrap();
        assert_eq!(doc.line_count(), 3);
        assert_eq!(
            doc.position(1),
            Ok(Position {
                line: 0,
                byte_column: 1
            })
        );
        assert_eq!(doc.position(2), Err(ServiceError::InvalidRange));
        assert_eq!(
            doc.position(3),
            Ok(Position {
                line: 1,
                byte_column: 0
            })
        );
        assert_eq!(
            doc.position(7),
            Ok(Position {
                line: 2,
                byte_column: 2
            })
        );
        let mut output = Vec::new();
        doc.write_to(&mut output).unwrap();
        assert_eq!(output, source);
        let trailing = DocumentBuffer::new("\r\n");
        assert_eq!(
            trailing.position(2),
            Ok(Position {
                line: 1,
                byte_column: 0
            })
        );
    }

    #[test]
    fn backward_selection_keeps_head_and_normalizes_range() {
        let doc = DocumentBuffer::new("é\r\n🚀");
        let selection = doc.selection(8, 0).unwrap();
        assert_eq!((selection.anchor(), selection.head()), (8, 0));
        assert_eq!(selection.range(), TextRange(0..8));
        assert_eq!(doc.selection(8, 3), Err(ServiceError::InvalidRange));
    }
}
