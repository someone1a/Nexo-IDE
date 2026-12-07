//! Incremental Tree-sitter parsing and visible semantic captures.
pub mod worker;

use std::ops::Range;

use ropey::{Rope, iter::Chunks};
use tree_sitter::{
    InputEdit, Language, Node, Parser, Point, Query, QueryCursor, StreamingIterator, TextProvider,
    Tree,
};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_CAPTURES: usize = 32_768;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Version {
    pub document: u64,
    pub generation: u64,
    pub revision: u64,
}

#[derive(Clone, Copy, Debug)]
pub enum Syntax {
    Html,
    Css,
    JavaScript,
    TypeScript,
    Json,
    Python,
    Rust,
}

impl Syntax {
    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension.to_ascii_lowercase().as_str() {
            "html" | "htm" => Some(Self::Html),
            "css" => Some(Self::Css),
            "js" | "mjs" | "cjs" => Some(Self::JavaScript),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "json" => Some(Self::Json),
            "py" | "pyi" => Some(Self::Python),
            "rs" => Some(Self::Rust),
            _ => None,
        }
    }

    fn grammar(self) -> (Language, &'static str) {
        match self {
            Self::Html => (
                tree_sitter_html::LANGUAGE.into(),
                tree_sitter_html::HIGHLIGHTS_QUERY,
            ),
            Self::Css => (
                tree_sitter_css::LANGUAGE.into(),
                tree_sitter_css::HIGHLIGHTS_QUERY,
            ),
            Self::JavaScript => (
                tree_sitter_javascript::LANGUAGE.into(),
                tree_sitter_javascript::HIGHLIGHT_QUERY,
            ),
            Self::TypeScript => (
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                tree_sitter_typescript::HIGHLIGHTS_QUERY,
            ),
            Self::Json => (
                tree_sitter_json::LANGUAGE.into(),
                tree_sitter_json::HIGHLIGHTS_QUERY,
            ),
            Self::Python => (
                tree_sitter_python::LANGUAGE.into(),
                tree_sitter_python::HIGHLIGHTS_QUERY,
            ),
            Self::Rust => (
                tree_sitter_rust::LANGUAGE.into(),
                tree_sitter_rust::HIGHLIGHTS_QUERY,
            ),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SyntaxError {
    Stale { actual: Version },
    InvalidRange,
    RevisionOverflow,
    RevisionGap { expected: u64, received: u64 },
    Limit,
    Language(String),
    Query(String),
    Parse,
}

pub struct Edit<'a> {
    pub bytes: Range<usize>,
    pub replacement: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Capture {
    pub start: usize,
    pub end: usize,
    pub category: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct VisibleCaptures {
    pub version: Version,
    pub spans: Vec<Capture>,
}

pub struct SyntaxDocument {
    parser: Parser,
    query: Query,
    rope: Rope,
    tree: Tree,
    version: Version,
}

impl SyntaxDocument {
    pub fn new(syntax: Syntax, version: Version, text: &str) -> Result<Self, SyntaxError> {
        if text.len() > MAX_BYTES {
            return Err(SyntaxError::Limit);
        }
        Self::from_rope(syntax, version, Rope::from_str(text))
    }

    pub fn from_rope(syntax: Syntax, version: Version, rope: Rope) -> Result<Self, SyntaxError> {
        if rope.len_bytes() > MAX_BYTES {
            return Err(SyntaxError::Limit);
        }
        let (language, patterns) = syntax.grammar();
        let mut parser = Parser::new();
        parser
            .set_language(&language)
            .map_err(|error| SyntaxError::Language(error.to_string()))?;
        let query = if matches!(syntax, Syntax::TypeScript) {
            // The TypeScript package adds type captures to the JavaScript base.
            let patterns = format!("{}\n{patterns}", tree_sitter_javascript::HIGHLIGHT_QUERY);
            Query::new(&language, &patterns)
        } else {
            Query::new(&language, patterns)
        }
        .map_err(|error| SyntaxError::Query(error.to_string()))?;
        let tree = parse(&mut parser, &rope, None)?;
        Ok(Self {
            parser,
            query,
            rope,
            tree,
            version,
        })
    }

    /// Ranges are relative to the text after all earlier edits in the transaction.
    pub fn apply(&mut self, expected: Version, edits: &[Edit<'_>]) -> Result<Version, SyntaxError> {
        self.expect(expected)?;
        if edits.is_empty() {
            return Ok(self.version);
        }
        let next_revision = self
            .version
            .revision
            .checked_add(1)
            .ok_or(SyntaxError::RevisionOverflow)?;
        let mut rope = self.rope.clone();
        let mut old_tree = self.tree.clone();
        for edit in edits {
            let start = edit.bytes.start;
            let end = edit.bytes.end;
            let chars = char_range(&rope, edit.bytes.clone())?;
            let start_position = point(&rope, start);
            let old_end_position = point(&rope, end);
            if edit.replacement.len() > MAX_BYTES - (rope.len_bytes() - (end - start)) {
                return Err(SyntaxError::Limit);
            }
            rope.remove(chars.clone());
            rope.insert(chars.start, edit.replacement);
            let new_end = start + edit.replacement.len();
            old_tree.edit(&InputEdit {
                start_byte: start,
                old_end_byte: end,
                new_end_byte: new_end,
                start_position,
                old_end_position,
                new_end_position: point(&rope, new_end),
            });
        }
        let tree = parse(&mut self.parser, &rope, Some(&old_tree))?;
        self.rope = rope;
        self.tree = tree;
        self.version.revision = next_revision;
        Ok(self.version)
    }

    /// Recover a revision gap, undo/redo without a delta, or a reload using a
    /// complete snapshot. Reopened editor generations use a fresh document.
    pub fn replace_snapshot(&mut self, version: Version, text: &str) -> Result<(), SyntaxError> {
        if text.len() > MAX_BYTES {
            return Err(SyntaxError::Limit);
        }
        self.replace_rope(version, Rope::from_str(text))
    }

    pub fn replace_rope(&mut self, version: Version, rope: Rope) -> Result<(), SyntaxError> {
        if version.document != self.version.document
            || version.generation != self.version.generation
            || version.revision <= self.version.revision
        {
            return Err(SyntaxError::Stale {
                actual: self.version,
            });
        }
        if rope.len_bytes() > MAX_BYTES {
            return Err(SyntaxError::Limit);
        }
        let tree = parse(&mut self.parser, &rope, None)?;
        self.rope = rope;
        self.tree = tree;
        self.version = version;
        Ok(())
    }

    pub fn captures(
        &self,
        expected: Version,
        visible: Range<usize>,
    ) -> Result<VisibleCaptures, SyntaxError> {
        self.expect(expected)?;
        char_range(&self.rope, visible.clone())?;
        let mut spans = Vec::new();
        if !visible.is_empty() {
            let mut cursor = QueryCursor::new();
            cursor.set_match_limit(1024);
            cursor.set_byte_range(visible.clone());
            let mut captures =
                cursor.captures(&self.query, self.tree.root_node(), RopeText(&self.rope));
            while let Some((matched, index)) = captures.next() {
                let capture = matched.captures[*index];
                let start = capture.node.start_byte().max(visible.start);
                let end = capture.node.end_byte().min(visible.end);
                if start < end {
                    if spans.len() == MAX_CAPTURES {
                        return Err(SyntaxError::Limit);
                    }
                    spans.push(Capture {
                        start,
                        end,
                        category: self.query.capture_names()[capture.index as usize].to_owned(),
                    });
                }
            }
            if cursor.did_exceed_match_limit() {
                return Err(SyntaxError::Limit);
            }
        }
        spans.sort_unstable();
        spans.dedup();
        Ok(VisibleCaptures {
            version: self.version,
            spans,
        })
    }

    pub fn has_parse_errors(&self) -> bool {
        self.tree.root_node().has_error()
    }

    fn expect(&self, expected: Version) -> Result<(), SyntaxError> {
        if expected == self.version {
            Ok(())
        } else {
            Err(SyntaxError::Stale {
                actual: self.version,
            })
        }
    }
}

fn parse(parser: &mut Parser, rope: &Rope, old: Option<&Tree>) -> Result<Tree, SyntaxError> {
    let mut read = |offset, _| {
        if offset >= rope.len_bytes() {
            return &[][..];
        }
        let (chunk, start, _, _) = rope.chunk_at_byte(offset);
        &chunk.as_bytes()[offset - start..]
    };
    let tree = parser.parse_with_options(&mut read, old, None);
    if tree.is_none() {
        parser.reset();
    }
    tree.ok_or(SyntaxError::Parse)
}

fn char_range(rope: &Rope, bytes: Range<usize>) -> Result<Range<usize>, SyntaxError> {
    if bytes.start > bytes.end || bytes.end > rope.len_bytes() {
        return Err(SyntaxError::InvalidRange);
    }
    let start = rope.byte_to_char(bytes.start);
    let end = rope.byte_to_char(bytes.end);
    if rope.char_to_byte(start) != bytes.start || rope.char_to_byte(end) != bytes.end {
        return Err(SyntaxError::InvalidRange);
    }
    Ok(start..end)
}

fn point(rope: &Rope, byte: usize) -> Point {
    // Ropey is configured for LF/CRLF, matching Tree-sitter row counting.
    let line = rope.byte_to_line(byte);
    Point::new(line, byte - rope.line_to_byte(line))
}

struct RopeText<'a>(&'a Rope);

impl<'a> TextProvider<&'a [u8]> for RopeText<'a> {
    type I = std::iter::Map<Chunks<'a>, fn(&'a str) -> &'a [u8]>;

    fn text(&mut self, node: Node<'_>) -> Self::I {
        self.0
            .byte_slice(node.byte_range())
            .chunks()
            .map(str::as_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INITIAL: Version = Version {
        document: 7,
        generation: 2,
        revision: 0,
    };

    #[test]
    fn first_wave_grammars_parse_and_produce_semantic_captures() {
        let fixtures = [
            (Syntax::Html, "<main class='demo'>Nexo</main>", "tag"),
            (Syntax::Css, ".demo { color: red; }", "property"),
            (Syntax::JavaScript, "const name = 'Nexo';", "keyword"),
            (Syntax::TypeScript, "const name: string = 'Nexo';", "type"),
            (Syntax::Json, r#"{"name": "Nexo"}"#, "string"),
            (
                Syntax::Python,
                "def greet():\n    return 'Nexo'\n",
                "keyword",
            ),
            (
                Syntax::Rust,
                r#"fn greet() -> &'static str { "Nexo" }"#,
                "function",
            ),
        ];
        for (syntax, text, expected) in fixtures {
            let document = SyntaxDocument::new(syntax, INITIAL, text).unwrap();
            assert!(!document.has_parse_errors(), "{syntax:?}");
            let response = document.captures(INITIAL, 0..text.len()).unwrap();
            assert!(
                response
                    .spans
                    .iter()
                    .any(|span| span.category.contains(expected)),
                "{syntax:?} expected {expected}: {:?}",
                response.spans
            );
        }
    }

    #[test]
    fn incremental_transaction_matches_fresh_parse_through_unicode_and_crlf() {
        let old = "{\r\n  \"emoji\": \"中😀\",\r\n  \"count\": 1\r\n}";
        let start = old.find("中😀").unwrap();
        let first = Edit {
            bytes: start..start + "中😀".len(),
            replacement: "é",
        };
        let updated = old.replace("中😀", "é");
        let count = updated.find('1').unwrap();
        let second = Edit {
            bytes: count..count + 1,
            replacement: "201",
        };
        let final_text = updated.replace('1', "201");
        let mut document = SyntaxDocument::new(Syntax::Json, INITIAL, old).unwrap();
        let version = document.apply(INITIAL, &[first, second]).unwrap();
        let full = SyntaxDocument::new(Syntax::Json, version, &final_text).unwrap();
        assert_eq!(document.rope.to_string(), final_text);
        assert_eq!(
            document.tree.root_node().to_sexp(),
            full.tree.root_node().to_sexp()
        );
        assert_eq!(
            document.captures(version, 0..final_text.len()),
            full.captures(version, 0..final_text.len())
        );
    }

    #[test]
    fn invalid_edit_and_stale_generation_leave_state_intact() {
        let text = "\"😀\"";
        let mut document = SyntaxDocument::new(Syntax::Json, INITIAL, text).unwrap();
        let stale = Version {
            generation: 1,
            ..INITIAL
        };
        assert_eq!(
            document.captures(stale, 0..text.len()),
            Err(SyntaxError::Stale { actual: INITIAL })
        );
        let first = Edit {
            bytes: 0..0,
            replacement: " ",
        };
        let invalid = Edit {
            bytes: 3..4,
            replacement: "",
        };
        assert_eq!(
            document.apply(INITIAL, &[first, invalid]),
            Err(SyntaxError::InvalidRange)
        );
        assert_eq!(document.rope.to_string(), text);
        assert_eq!(document.version, INITIAL);
    }

    #[test]
    fn replacement_snapshot_restores_undo_or_reloads_and_rejects_old_results() {
        let mut document = SyntaxDocument::new(Syntax::Json, INITIAL, "[1]").unwrap();
        let edited = document
            .apply(
                INITIAL,
                &[Edit {
                    bytes: 1..2,
                    replacement: "123",
                }],
            )
            .unwrap();
        let undo = Version {
            revision: 4,
            ..INITIAL
        };
        document.replace_snapshot(undo, "[1]").unwrap();
        assert_eq!(document.rope.to_string(), "[1]");
        assert_eq!(
            document.captures(edited, 0..3),
            Err(SyntaxError::Stale { actual: undo })
        );
        let redo = Version {
            revision: 5,
            ..INITIAL
        };
        document.replace_snapshot(redo, "[123]").unwrap();
        assert!(!document.has_parse_errors());
        assert_eq!(
            document.captures(redo, 1..4).unwrap().spans[0].category,
            "number"
        );
    }

    #[test]
    fn visible_queries_clip_captures_across_rope_chunks() {
        let prefix = "// padding\r\n".repeat(2048);
        let text = format!("{prefix}fn main() {{ let value = \"éclair\"; }}");
        let document = SyntaxDocument::new(Syntax::Rust, INITIAL, &text).unwrap();
        let start = text.find("clair").unwrap();
        let visible = start..start + 3;
        let captures = document.captures(INITIAL, visible.clone()).unwrap().spans;
        assert!(!captures.is_empty());
        assert!(
            captures
                .iter()
                .all(|span| visible.start <= span.start && span.end <= visible.end)
        );
        assert!(captures.iter().any(|span| span.category == "string"));
    }

    #[test]
    fn tree_sitter_points_count_lf_and_byte_columns() {
        let rope = Rope::from_str("é\r\n😀\rX\u{2028}z\n");
        assert_eq!(point(&rope, 2), Point::new(0, 2));
        assert_eq!(point(&rope, 3), Point::new(0, 3));
        assert_eq!(point(&rope, 4), Point::new(1, 0));
        assert_eq!(point(&rope, 8), Point::new(1, 4));
        assert_eq!(point(&rope, 14), Point::new(1, 10));
        assert_eq!(point(&rope, 15), Point::new(2, 0));
    }

    #[test]
    fn ordered_edits_join_and_split_crlf_and_keep_multibyte_capture_boundaries() {
        let old = "{\r\n\"g\":\"👩🏽‍💻e\u{301}\",\n\"n\":0\r\n}";
        let mut expected = old.to_owned();
        let first_cr = old.find('\r').unwrap();
        let strip_cr = Edit {
            bytes: first_cr..first_cr + 1,
            replacement: "",
        };
        expected.replace_range(strip_cr.bytes.clone(), "");
        let emoji = expected.find("👩🏽‍💻").unwrap();
        let emoji_end = emoji + "👩🏽‍💻".len();
        let substitute = Edit {
            bytes: emoji..emoji_end,
            replacement: "日本🚀",
        };
        expected.replace_range(substitute.bytes.clone(), substitute.replacement);
        let newline = expected.find(",\n").unwrap() + 1;
        let add_cr = Edit {
            bytes: newline..newline,
            replacement: "\r",
        };
        expected.replace_range(add_cr.bytes.clone(), add_cr.replacement);

        let mut doc = SyntaxDocument::new(Syntax::Json, INITIAL, old).unwrap();
        let version = doc.apply(INITIAL, &[strip_cr, substitute, add_cr]).unwrap();
        let fresh = SyntaxDocument::new(Syntax::Json, version, &expected).unwrap();
        let current = doc.captures(version, 0..expected.len()).unwrap();
        assert_eq!(current, fresh.captures(version, 0..expected.len()).unwrap());
        assert_eq!(
            doc.tree.root_node().to_sexp(),
            fresh.tree.root_node().to_sexp()
        );
        assert!(current.spans.iter().all(|span| {
            expected.is_char_boundary(span.start) && expected.is_char_boundary(span.end)
        }));
    }
}
