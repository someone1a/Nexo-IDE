use std::ops::Range;
use std::path::Path;

#[cfg(test)]
use std::cell::Cell;

#[cfg(test)]
thread_local! {
    static LEXICAL_CONTEXT_CALLS: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
fn reset_lexical_context_calls() {
    LEXICAL_CONTEXT_CALLS.with(|calls| calls.set(0));
}

#[cfg(test)]
fn lexical_context_calls() -> usize {
    LEXICAL_CONTEXT_CALLS.with(Cell::get)
}

const INDENT_UNIT: &str = "    ";
const CONTEXT_SCAN_WINDOW_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebEditLanguage {
    Html,
    Angular,
    Css,
    Scss,
    JavaScript,
    TypeScript,
    React,
    Rust,
    Python,
    Json,
    Jsonc,
    Yaml,
    Toml,
    Markdown,
    Plain,
}

impl WebEditLanguage {
    pub fn from_path(path: Option<&Path>) -> Self {
        let Some(path) = path else {
            return Self::Plain;
        };

        if let Some(name) = path.file_name().and_then(|value| value.to_str()) {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".component.html") {
                return Self::Angular;
            }
        }

        let ext = path
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase());

        match ext.as_deref() {
            Some("html" | "htm" | "svg") => Self::Html,
            Some("css") => Self::Css,
            Some("scss" | "sass" | "less") => Self::Scss,
            Some("js" | "mjs" | "cjs") => Self::JavaScript,
            Some("ts" | "mts" | "cts") => Self::TypeScript,
            Some("jsx" | "tsx") => Self::React,
            Some("rs") => Self::Rust,
            Some("py" | "pyw") => Self::Python,
            Some("json") => Self::Json,
            Some("jsonc" | "json5") => Self::Jsonc,
            Some("yml" | "yaml") => Self::Yaml,
            Some("toml") => Self::Toml,
            Some("md" | "markdown" | "mdx") => Self::Markdown,
            _ => Self::Plain,
        }
    }

    fn comment_syntax(self) -> Option<CommentSyntax> {
        match self {
            Self::Scss
            | Self::JavaScript
            | Self::TypeScript
            | Self::React
            | Self::Rust
            | Self::Jsonc => Some(CommentSyntax::Line("//")),
            Self::Python | Self::Yaml | Self::Toml => Some(CommentSyntax::Line("#")),
            Self::Html | Self::Angular | Self::Markdown => Some(CommentSyntax::Block {
                open: "<!-- ",
                close: " -->",
                open_trim: "<!--",
                close_trim: "-->",
            }),
            Self::Css => Some(CommentSyntax::Block {
                open: "/* ",
                close: " */",
                open_trim: "/*",
                close_trim: "*/",
            }),
            Self::Json | Self::Plain => None,
        }
    }

    fn supports_tag_auto_close(self) -> bool {
        matches!(self, Self::Html | Self::Angular | Self::React)
    }

    fn is_markup(self) -> bool {
        matches!(self, Self::Html | Self::Angular)
    }

    fn supports_hash_comments(self) -> bool {
        matches!(self, Self::Python | Self::Yaml | Self::Toml)
    }

    fn supports_slash_comments(self) -> bool {
        matches!(
            self,
            Self::Scss
                | Self::JavaScript
                | Self::TypeScript
                | Self::React
                | Self::Rust
                | Self::Jsonc
        )
    }

    fn supports_c_block_comments(self) -> bool {
        matches!(
            self,
            Self::Css
                | Self::Scss
                | Self::JavaScript
                | Self::TypeScript
                | Self::React
                | Self::Rust
                | Self::Jsonc
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommentSyntax {
    Line(&'static str),
    Block {
        open: &'static str,
        close: &'static str,
        open_trim: &'static str,
        close_trim: &'static str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LexicalContext {
    Normal,
    InComment,
    InString(u8),
    InInterpolation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebTextEdit {
    pub range: Range<usize>,
    pub replacement: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebEditResult {
    pub edits: Vec<WebTextEdit>,
    pub next_anchor: usize,
    pub next_head: usize,
}

#[derive(Debug, Clone, Copy)]
struct LineRange {
    start: usize,
    content_end: usize,
}

pub fn compute_char_edit(
    text: &str,
    anchor: usize,
    head: usize,
    ch: char,
    lang: WebEditLanguage,
) -> Option<WebEditResult> {
    if !is_char_edit_candidate(ch, lang) {
        return None;
    }

    if anchor > text.len()
        || head > text.len()
        || !text.is_char_boundary(anchor)
        || !text.is_char_boundary(head)
    {
        return None;
    }

    let sel_start = anchor.min(head);
    let sel_end = anchor.max(head);
    let reversed = head < anchor;

    if sel_start < sel_end {
        let close = pair_for_open(ch)?;
        let selected = &text[sel_start..sel_end];
        let mut replacement =
            String::with_capacity(ch.len_utf8() + selected.len() + close.len_utf8());
        replacement.push(ch);
        replacement.push_str(selected);
        replacement.push(close);
        let inner_start = sel_start + ch.len_utf8();
        let inner_end = inner_start + selected.len();
        let (next_anchor, next_head) = if reversed {
            (inner_end, inner_start)
        } else {
            (inner_start, inner_end)
        };
        return Some(WebEditResult {
            edits: vec![WebTextEdit {
                range: sel_start..sel_end,
                replacement,
            }],
            next_anchor,
            next_head,
        });
    }

    let pos = sel_start;
    let next_ch = text[pos..].chars().next();
    let can_overtype = is_closing_delimiter(ch) && next_ch == Some(ch);
    let close_pair = pair_for_open(ch);
    let can_open_pair = close_pair.is_some()
        && if is_quote(ch) {
            quote_position_allows_auto_close(text, pos, ch, next_ch, lang)
        } else {
            !matches!(next_ch, Some(c) if c.is_alphanumeric() || c == '_')
        };
    let can_close_tag = ch == '>' && lang.supports_tag_auto_close();

    if !can_overtype && !can_open_pair && !can_close_tag {
        return None;
    }

    let ctx = lexical_context_at(text, pos, lang);

    if can_overtype {
        let should_overtype = match ch {
            ')' | '}' | ']' => {
                !matches!(ctx, LexicalContext::InComment | LexicalContext::InString(_))
            }
            '"' | '\'' | '`' => {
                !is_escaped_at(text, pos)
                    && matches!(ctx, LexicalContext::InString(quote) if quote == ch as u8)
            }
            _ => false,
        };
        if should_overtype {
            let next = pos + ch.len_utf8();
            return Some(WebEditResult {
                edits: Vec::new(),
                next_anchor: next,
                next_head: next,
            });
        }
    }

    if can_open_pair && let Some(close) = close_pair {
        if matches!(ctx, LexicalContext::InComment | LexicalContext::InString(_)) {
            return None;
        }

        if is_quote(ch) && lang.is_markup() && ch == '\'' {
            let in_tag_or_interp = matches!(ctx, LexicalContext::InInterpolation)
                || is_inside_markup_tag_header(&text[..pos]);
            if !in_tag_or_interp {
                return None;
            }
        }

        let replacement = format!("{ch}{close}");
        let cursor = pos + ch.len_utf8();
        return Some(WebEditResult {
            edits: vec![WebTextEdit {
                range: pos..pos,
                replacement,
            }],
            next_anchor: cursor,
            next_head: cursor,
        });
    }

    if can_close_tag {
        if !matches!(ctx, LexicalContext::Normal) {
            return None;
        }
        let tag_name = detect_unclosed_open_tag(&text[..pos], lang)?;
        if is_void_html_tag(&tag_name) {
            return None;
        }
        let existing_close = format!("</{tag_name}>");
        if text[pos..].starts_with(&existing_close) {
            return None;
        }
        let replacement = format!("></{tag_name}>");
        let cursor = pos + 1;
        return Some(WebEditResult {
            edits: vec![WebTextEdit {
                range: pos..pos,
                replacement,
            }],
            next_anchor: cursor,
            next_head: cursor,
        });
    }

    None
}

pub fn compute_backspace_pair_edit(
    text: &str,
    anchor: usize,
    head: usize,
) -> Option<WebEditResult> {
    if anchor != head || anchor == 0 || anchor >= text.len() {
        return None;
    }
    if !text.is_char_boundary(anchor - 1) || !text.is_char_boundary(anchor + 1) {
        return None;
    }
    let prev = text.as_bytes()[anchor - 1];
    let next = text.as_bytes()[anchor];
    let is_empty_pair = matches!(
        (prev, next),
        (b'(', b')') | (b'{', b'}') | (b'[', b']') | (b'"', b'"') | (b'\'', b'\'') | (b'`', b'`')
    );
    if !is_empty_pair {
        return None;
    }
    Some(WebEditResult {
        edits: vec![WebTextEdit {
            range: (anchor - 1)..(anchor + 1),
            replacement: String::new(),
        }],
        next_anchor: anchor - 1,
        next_head: anchor - 1,
    })
}

pub fn compute_enter_edit(
    text: &str,
    anchor: usize,
    head: usize,
    nl: &str,
    lang: WebEditLanguage,
) -> Option<WebEditResult> {
    if anchor > text.len()
        || head > text.len()
        || !text.is_char_boundary(anchor)
        || !text.is_char_boundary(head)
    {
        return None;
    }

    let sel_start = anchor.min(head);
    let sel_end = anchor.max(head);
    let line_start = text[..sel_start].rfind('\n').map_or(0, |idx| idx + 1);
    let line_before = &text[line_start..sel_start];
    let base_indent = leading_whitespace(line_before);

    let trimmed_before = line_before.trim_end_matches([' ', '\t']);
    let before_trim_len = line_before.len() - trimmed_before.len();
    let after_slice = &text[sel_end..];
    let trimmed_after = after_slice.trim_start_matches([' ', '\t']);
    let after_trim_len = after_slice.len() - trimmed_after.len();

    let ctx = lexical_context_at(text, sel_start, lang);
    let in_code_text = !matches!(ctx, LexicalContext::InComment | LexicalContext::InString(_));

    let straddling_bracket = in_code_text
        && matches!(
            (trimmed_before.chars().last(), trimmed_after.chars().next()),
            (Some('('), Some(')')) | (Some('{'), Some('}')) | (Some('['), Some(']'))
        );

    let straddling_tag = in_code_text
        && lang.supports_tag_auto_close()
        && trailing_open_tag_name(trimmed_before, lang)
            .is_some_and(|tag| trimmed_after.starts_with(&format!("</{tag}>")));

    if straddling_bracket || straddling_tag {
        let replace_start = sel_start - before_trim_len;
        let replace_end = sel_end + after_trim_len;
        let middle_line = format!("{nl}{base_indent}{INDENT_UNIT}");
        let closing_line = format!("{nl}{base_indent}");
        let cursor = replace_start + middle_line.len();
        return Some(WebEditResult {
            edits: vec![WebTextEdit {
                range: replace_start..replace_end,
                replacement: format!("{middle_line}{closing_line}"),
            }],
            next_anchor: cursor,
            next_head: cursor,
        });
    }

    let increase_indent = in_code_text
        && (matches!(trimmed_before.chars().last(), Some('{' | '(' | '['))
            || (lang == WebEditLanguage::Python && trimmed_before.ends_with(':'))
            || (lang.supports_tag_auto_close()
                && trailing_open_tag_name(trimmed_before, lang)
                    .is_some_and(|tag| !trimmed_after.starts_with(&format!("</{tag}>")))));

    let replacement = if increase_indent {
        format!("{nl}{base_indent}{INDENT_UNIT}")
    } else {
        format!("{nl}{base_indent}")
    };
    let cursor = sel_start + replacement.len();
    Some(WebEditResult {
        edits: vec![WebTextEdit {
            range: sel_start..sel_end,
            replacement,
        }],
        next_anchor: cursor,
        next_head: cursor,
    })
}

pub fn compute_toggle_comment(
    text: &str,
    anchor: usize,
    head: usize,
    lang: WebEditLanguage,
) -> Option<WebEditResult> {
    if anchor > text.len()
        || head > text.len()
        || !text.is_char_boundary(anchor)
        || !text.is_char_boundary(head)
    {
        return None;
    }

    let syntax = lang.comment_syntax()?;
    let lines = collect_lines(text);
    if lines.is_empty() {
        return None;
    }

    let sel_start = anchor.min(head);
    let sel_end = anchor.max(head);
    let start_line = line_index_for_byte(&lines, sel_start);
    let mut end_line = line_index_for_byte(&lines, sel_end);
    if sel_end > sel_start && end_line > start_line && sel_end == lines[end_line].start {
        end_line -= 1;
    }

    let (tagged_edits, cursor_override) = match syntax {
        CommentSyntax::Line(marker) => (
            compute_line_comment_edits(text, &lines[start_line..=end_line], marker)
                .into_iter()
                .map(|edit| (edit, true))
                .collect(),
            None,
        ),
        CommentSyntax::Block {
            open,
            close,
            open_trim,
            close_trim,
        } => compute_block_comment_edits(
            text, &lines, start_line, end_line, sel_start, sel_end, open, close, open_trim,
            close_trim,
        ),
    };

    if tagged_edits.is_empty() {
        return None;
    }

    let (next_anchor, next_head) = if let Some(cursor) = cursor_override
        && anchor == head
    {
        (cursor, cursor)
    } else {
        (
            map_offset_through_edits(anchor, &tagged_edits),
            map_offset_through_edits(head, &tagged_edits),
        )
    };
    let edits = tagged_edits.into_iter().map(|(edit, _)| edit).collect();

    Some(WebEditResult {
        edits,
        next_anchor,
        next_head,
    })
}

fn compute_line_comment_edits(
    text: &str,
    slice_lines: &[LineRange],
    marker: &str,
) -> Vec<WebTextEdit> {
    let non_empty: Vec<LineRange> = slice_lines
        .iter()
        .copied()
        .filter(|line| !text[line.start..line.content_end].trim().is_empty())
        .collect();
    let targets = if non_empty.is_empty() {
        vec![slice_lines[0]]
    } else {
        non_empty
    };

    let all_commented = targets.iter().all(|line| {
        let content = &text[line.start..line.content_end];
        let indent_len = leading_whitespace(content).len();
        content[indent_len..].starts_with(marker)
    });

    if all_commented {
        targets
            .into_iter()
            .filter_map(|line| {
                let content = &text[line.start..line.content_end];
                let indent_len = leading_whitespace(content).len();
                let marker_start = line.start + indent_len;
                let after_marker = marker_start + marker.len();
                if !text[marker_start..].starts_with(marker) {
                    return None;
                }
                let remove_end =
                    if after_marker < line.content_end && text.as_bytes()[after_marker] == b' ' {
                        after_marker + 1
                    } else {
                        after_marker
                    };
                Some(WebTextEdit {
                    range: marker_start..remove_end,
                    replacement: String::new(),
                })
            })
            .collect()
    } else {
        let min_indent = targets
            .iter()
            .filter(|line| !text[line.start..line.content_end].trim().is_empty())
            .map(|line| leading_whitespace(&text[line.start..line.content_end]).len())
            .min()
            .unwrap_or(0);
        let insert_text = format!("{marker} ");
        targets
            .into_iter()
            .map(|line| {
                let line_len = line.content_end - line.start;
                let offset = line.start + min_indent.min(line_len);
                WebTextEdit {
                    range: offset..offset,
                    replacement: insert_text.clone(),
                }
            })
            .collect()
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_block_comment_edits(
    text: &str,
    lines: &[LineRange],
    start_line: usize,
    end_line: usize,
    sel_start: usize,
    sel_end: usize,
    open: &str,
    close: &str,
    open_trim: &str,
    close_trim: &str,
) -> (Vec<(WebTextEdit, bool)>, Option<usize>) {
    if start_line == end_line && sel_start < sel_end {
        let line = lines[start_line];
        let trimmed_line = text[line.start..line.content_end].trim();
        let selected = &text[sel_start..sel_end];
        if selected.starts_with(open_trim) && selected.ends_with(close_trim) {
            let inner_start = sel_start
                + if text[sel_start..].starts_with(open) {
                    open.len()
                } else {
                    open_trim.len()
                };
            let inner_end = sel_end
                - if text[..sel_end].ends_with(close) {
                    close.len()
                } else {
                    close_trim.len()
                };
            if inner_start <= inner_end {
                return (
                    vec![
                        (
                            WebTextEdit {
                                range: sel_start..inner_start,
                                replacement: String::new(),
                            },
                            true,
                        ),
                        (
                            WebTextEdit {
                                range: inner_end..sel_end,
                                replacement: String::new(),
                            },
                            false,
                        ),
                    ],
                    None,
                );
            }
        }
        if !trimmed_line.is_empty() && selected != trimmed_line {
            let line_before = text[line.start..sel_start].trim();
            let line_after = text[sel_end..line.content_end].trim();
            if !line_before.is_empty() || !line_after.is_empty() {
                if text[line.start..sel_start].ends_with(open)
                    && text[sel_end..line.content_end].starts_with(close)
                {
                    return (
                        vec![
                            (
                                WebTextEdit {
                                    range: (sel_start - open.len())..sel_start,
                                    replacement: String::new(),
                                },
                                true,
                            ),
                            (
                                WebTextEdit {
                                    range: sel_end..(sel_end + close.len()),
                                    replacement: String::new(),
                                },
                                false,
                            ),
                        ],
                        None,
                    );
                }
                return (
                    vec![
                        (
                            WebTextEdit {
                                range: sel_start..sel_start,
                                replacement: open.to_owned(),
                            },
                            true,
                        ),
                        (
                            WebTextEdit {
                                range: sel_end..sel_end,
                                replacement: close.to_owned(),
                            },
                            false,
                        ),
                    ],
                    None,
                );
            }
        }
    }

    let non_empty: Vec<LineRange> = lines[start_line..=end_line]
        .iter()
        .copied()
        .filter(|line| !text[line.start..line.content_end].trim().is_empty())
        .collect();
    let (first_line, last_line) =
        if let (Some(first), Some(last)) = (non_empty.first(), non_empty.last()) {
            (*first, *last)
        } else {
            (lines[start_line], lines[end_line])
        };

    let first_content = &text[first_line.start..first_line.content_end];
    let first_indent = leading_whitespace(first_content).len();
    let first_trim_start = first_line.start + first_indent;

    let last_content = &text[last_line.start..last_line.content_end];
    let last_trail_ws = last_content.len() - last_content.trim_end_matches([' ', '\t']).len();
    let last_trim_end = last_line.content_end - last_trail_ws;

    if text[first_trim_start..first_line.content_end].starts_with(open_trim)
        && text[last_line.start..last_trim_end].ends_with(close_trim)
    {
        let open_end = if text[first_trim_start..].starts_with(open) {
            first_trim_start + open.len()
        } else {
            first_trim_start + open_trim.len()
        };
        let close_start = if text[..last_trim_end].ends_with(close) {
            last_trim_end - close.len()
        } else {
            last_trim_end - close_trim.len()
        };
        if open_end <= close_start {
            return (
                vec![
                    (
                        WebTextEdit {
                            range: first_trim_start..open_end,
                            replacement: String::new(),
                        },
                        true,
                    ),
                    (
                        WebTextEdit {
                            range: close_start..last_trim_end,
                            replacement: String::new(),
                        },
                        false,
                    ),
                ],
                None,
            );
        }
    }

    let (open_pos, close_pos) = if non_empty.is_empty() {
        let pos = first_trim_start;
        let end_pos = if start_line == end_line {
            pos
        } else {
            last_trim_end.max(pos)
        };
        (pos, end_pos)
    } else {
        let min_indent = non_empty
            .iter()
            .map(|line| leading_whitespace(&text[line.start..line.content_end]).len())
            .min()
            .unwrap_or(0);
        let pos = first_line.start + min_indent.min(first_line.content_end - first_line.start);
        (pos, last_trim_end.max(pos))
    };

    if open_pos == close_pos {
        return (
            vec![(
                WebTextEdit {
                    range: open_pos..open_pos,
                    replacement: format!("{open}{close}"),
                },
                true,
            )],
            Some(open_pos + open.len()),
        );
    }

    (
        vec![
            (
                WebTextEdit {
                    range: open_pos..open_pos,
                    replacement: open.to_owned(),
                },
                true,
            ),
            (
                WebTextEdit {
                    range: close_pos..close_pos,
                    replacement: close.to_owned(),
                },
                false,
            ),
        ],
        None,
    )
}

fn map_offset_through_edits(offset: usize, edits: &[(WebTextEdit, bool)]) -> usize {
    let mut delta: isize = 0;
    for (edit, shift_at_start) in edits {
        let removed_len = edit.range.end - edit.range.start;
        let inserted_len = edit.replacement.len();
        if edit.range.end < offset {
            delta += inserted_len as isize - removed_len as isize;
        } else if edit.range.start == edit.range.end && edit.range.start == offset {
            if *shift_at_start {
                delta += inserted_len as isize;
            }
        } else if offset >= edit.range.start && offset <= edit.range.end {
            let clamped = (edit.range.start as isize + delta + inserted_len as isize).max(0);
            return clamped as usize;
        }
    }
    (offset as isize + delta).max(0) as usize
}

fn collect_lines(text: &str) -> Vec<LineRange> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (idx, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            let content_end = if idx > start && text.as_bytes()[idx - 1] == b'\r' {
                idx - 1
            } else {
                idx
            };
            lines.push(LineRange { start, content_end });
            start = idx + 1;
        }
    }
    let content_end = if text.len() > start && text.as_bytes()[text.len() - 1] == b'\r' {
        text.len() - 1
    } else {
        text.len()
    };
    lines.push(LineRange { start, content_end });
    lines
}

fn line_index_for_byte(lines: &[LineRange], byte: usize) -> usize {
    match lines.binary_search_by_key(&byte, |line| line.start) {
        Ok(idx) => idx,
        Err(idx) => idx.saturating_sub(1),
    }
}

fn pair_for_open(ch: char) -> Option<char> {
    match ch {
        '(' => Some(')'),
        '{' => Some('}'),
        '[' => Some(']'),
        '"' => Some('"'),
        '\'' => Some('\''),
        '`' => Some('`'),
        _ => None,
    }
}

fn is_closing_delimiter(ch: char) -> bool {
    matches!(ch, ')' | '}' | ']' | '"' | '\'' | '`')
}

fn is_quote(ch: char) -> bool {
    matches!(ch, '"' | '\'' | '`')
}

fn leading_whitespace(slice: &str) -> &str {
    let end = slice
        .char_indices()
        .find(|(_, ch)| *ch != ' ' && *ch != '\t')
        .map_or(slice.len(), |(idx, _)| idx);
    &slice[..end]
}

fn is_escaped_at(text: &str, pos: usize) -> bool {
    let mut backslashes = 0usize;
    let bytes = text.as_bytes();
    let mut idx = pos;
    while idx > 0 && bytes[idx - 1] == b'\\' {
        backslashes += 1;
        idx -= 1;
    }
    backslashes % 2 == 1
}

fn is_char_edit_candidate(ch: char, lang: WebEditLanguage) -> bool {
    pair_for_open(ch).is_some()
        || is_closing_delimiter(ch)
        || (ch == '>' && lang.supports_tag_auto_close())
}

fn quote_position_allows_auto_close(
    text: &str,
    pos: usize,
    ch: char,
    next_ch: Option<char>,
    lang: WebEditLanguage,
) -> bool {
    if !matches!(
        next_ch,
        None | Some(' ' | '\t' | '\r' | '\n' | ')' | '}' | ']' | ',' | ';' | ':' | '>' | '<')
    ) {
        return false;
    }

    if let Some(prev) = text[..pos].chars().next_back() {
        if prev.is_alphanumeric() || prev == '_' || prev == '\\' || prev == ch {
            return false;
        }
        if lang == WebEditLanguage::Rust && ch == '\'' && matches!(prev, '&' | '<') {
            return false;
        }
    }

    true
}

fn is_inside_markup_tag_header(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    let mut idx = bytes.len();
    let mut quote: Option<u8> = None;
    while idx > 0 {
        idx -= 1;
        let b = bytes[idx];
        if let Some(q) = quote {
            if b == q && !is_escaped_at(prefix, idx) {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'>' => return false,
            b'<' => return true,
            _ => {}
        }
    }
    false
}

pub fn lexical_context_at(text: &str, pos: usize, lang: WebEditLanguage) -> LexicalContext {
    #[cfg(test)]
    LEXICAL_CONTEXT_CALLS.with(|calls| calls.set(calls.get() + 1));

    let pos = pos.min(text.len());
    let mut start = pos.saturating_sub(CONTEXT_SCAN_WINDOW_BYTES);
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    if start > 0
        && let Some(rel) = text[start..pos].find('\n')
    {
        start += rel + 1;
    }

    let bytes = text.as_bytes();
    let mut i = start;
    if lang.is_markup() {
        let mut in_html_comment = false;
        let mut in_tag = false;
        let mut in_interp = false;
        let mut quote: Option<u8> = None;
        while i < pos {
            if in_html_comment {
                if bytes[i..].starts_with(b"-->") && i + 3 <= pos {
                    in_html_comment = false;
                    i += 3;
                    continue;
                }
                i += 1;
                continue;
            }

            if let Some(q) = quote {
                if bytes[i] == b'\\' && i + 1 < pos {
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    quote = None;
                }
                i += 1;
                continue;
            }

            if in_interp {
                if bytes[i..].starts_with(b"}}") && i + 2 <= pos {
                    in_interp = false;
                    i += 2;
                    continue;
                }
                if matches!(bytes[i], b'"' | b'\'') {
                    quote = Some(bytes[i]);
                }
                i += 1;
                continue;
            }

            if in_tag {
                if matches!(bytes[i], b'"' | b'\'') {
                    quote = Some(bytes[i]);
                } else if bytes[i] == b'>' {
                    in_tag = false;
                }
                i += 1;
                continue;
            }

            if bytes[i..].starts_with(b"<!--") && i + 4 <= pos {
                in_html_comment = true;
                i += 4;
                continue;
            }
            if bytes[i..].starts_with(b"{{") && i + 2 <= pos {
                in_interp = true;
                i += 2;
                continue;
            }
            if bytes[i] == b'<'
                && i + 1 < pos
                && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'/')
            {
                in_tag = true;
            }
            i += 1;
        }

        if in_html_comment {
            return LexicalContext::InComment;
        }
        if let Some(q) = quote {
            return LexicalContext::InString(q);
        }
        if in_interp {
            return LexicalContext::InInterpolation;
        }
        return LexicalContext::Normal;
    }

    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let mut in_html_comment = false;
    let mut quote: Option<u8> = None;

    while i < pos {
        if in_line_comment {
            if bytes[i] == b'\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }
        if in_block_comment {
            if bytes[i..].starts_with(b"*/") && i + 2 <= pos {
                in_block_comment = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if in_html_comment {
            if bytes[i..].starts_with(b"-->") && i + 3 <= pos {
                in_html_comment = false;
                i += 3;
                continue;
            }
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if bytes[i] == b'\\' && i + 1 < pos {
                i += 2;
                continue;
            }
            if bytes[i] == q || (q != b'`' && bytes[i] == b'\n') {
                quote = None;
            }
            i += 1;
            continue;
        }

        if lang.supports_slash_comments() && bytes[i..].starts_with(b"//") && i + 2 <= pos {
            in_line_comment = true;
            i += 2;
            continue;
        }
        if lang.supports_hash_comments() && bytes[i] == b'#' {
            in_line_comment = true;
            i += 1;
            continue;
        }
        if lang.supports_c_block_comments() && bytes[i..].starts_with(b"/*") && i + 2 <= pos {
            in_block_comment = true;
            i += 2;
            continue;
        }
        if lang == WebEditLanguage::Markdown && bytes[i..].starts_with(b"<!--") && i + 4 <= pos {
            in_html_comment = true;
            i += 4;
            continue;
        }
        if matches!(bytes[i], b'"' | b'`') {
            quote = Some(bytes[i]);
            i += 1;
            continue;
        }
        if bytes[i] == b'\'' {
            if lang == WebEditLanguage::Rust && is_rust_lifetime_quote(text, i) {
                i += 1;
                continue;
            }
            quote = Some(b'\'');
            i += 1;
            continue;
        }
        i += 1;
    }

    if in_line_comment || in_block_comment || in_html_comment {
        LexicalContext::InComment
    } else if let Some(q) = quote {
        LexicalContext::InString(q)
    } else {
        LexicalContext::Normal
    }
}

fn is_rust_lifetime_quote(text: &str, quote_pos: usize) -> bool {
    let bytes = text.as_bytes();
    let prev = quote_pos.checked_sub(1).map(|idx| bytes[idx]);
    if matches!(prev, Some(b'&' | b'<')) {
        return true;
    }
    let next = bytes.get(quote_pos + 1).copied();
    let after_next = bytes.get(quote_pos + 2).copied();
    matches!(next, Some(b) if b.is_ascii_alphabetic() || b == b'_') && after_next != Some(b'\'')
}

fn detect_unclosed_open_tag(prefix: &str, lang: WebEditLanguage) -> Option<String> {
    let trimmed = prefix.trim_end_matches([' ', '\t']);
    if trimmed.ends_with('/') || trimmed.ends_with('=') || trimmed.ends_with('-') {
        return None;
    }

    if is_inside_angular_control_flow_header(prefix) {
        return None;
    }

    let bytes = prefix.as_bytes();
    let mut idx = bytes.len();
    let mut quote: Option<u8> = None;
    let mut open_lt: Option<usize> = None;

    while idx > 0 {
        idx -= 1;
        let b = bytes[idx];
        if let Some(q) = quote {
            if b == q && !is_escaped_at(prefix, idx) {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'>' => return None,
            b'<' => {
                open_lt = Some(idx);
                break;
            }
            _ => {}
        }
    }

    let lt = open_lt?;
    if lang == WebEditLanguage::React
        && lt > 0
        && (bytes[lt - 1].is_ascii_alphanumeric() || matches!(bytes[lt - 1], b'_' | b')' | b']'))
    {
        return None;
    }

    let after_lt = &prefix[lt + 1..];
    let first_byte = *after_lt.as_bytes().first()?;
    if !first_byte.is_ascii_alphabetic() {
        return None;
    }

    let name_len = after_lt
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        .count();
    let tag_name = &after_lt[..name_len];
    let rest = &after_lt[name_len..];
    if !rest.is_empty() && !rest.as_bytes()[0].is_ascii_whitespace() {
        return None;
    }

    Some(tag_name.to_owned())
}

fn is_inside_angular_control_flow_header(prefix: &str) -> bool {
    let line_start = prefix.rfind('\n').map_or(0, |idx| idx + 1);
    let line = prefix[line_start..].trim_start();
    let is_control_line = [
        "@if",
        "@else",
        "@for",
        "@switch",
        "@case",
        "@defer",
        "@placeholder",
        "@loading",
    ]
    .iter()
    .any(|kw| line.starts_with(kw));
    if !is_control_line {
        return false;
    }

    let mut paren_depth = 0usize;
    let mut quote: Option<u8> = None;
    for (idx, b) in line.bytes().enumerate() {
        if let Some(q) = quote {
            if b == q && !is_escaped_at(line, idx) {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            _ => {}
        }
    }
    paren_depth > 0
}

fn trailing_open_tag_name(trimmed_before: &str, lang: WebEditLanguage) -> Option<String> {
    let without_gt = trimmed_before.strip_suffix('>')?;
    let tag_name = detect_unclosed_open_tag(without_gt, lang)?;
    if is_void_html_tag(&tag_name) {
        None
    } else {
        Some(tag_name)
    }
}

fn is_void_html_tag(tag_name: &str) -> bool {
    matches!(
        tag_name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_edits(text: &str, edits: &[WebTextEdit]) -> String {
        let mut sorted = edits.to_vec();
        sorted.sort_by_key(|item| std::cmp::Reverse(item.range.start));
        let mut out = text.to_owned();
        for edit in sorted {
            out.replace_range(edit.range, &edit.replacement);
        }
        out
    }

    #[test]
    fn language_detection_covers_angular_web_and_rust() {
        assert_eq!(
            WebEditLanguage::from_path(Some(Path::new("src/app/hero.component.html"))),
            WebEditLanguage::Angular
        );
        assert_eq!(
            WebEditLanguage::from_path(Some(Path::new("src/app/app.html"))),
            WebEditLanguage::Html
        );
        assert_eq!(
            WebEditLanguage::from_path(Some(Path::new("index.html"))),
            WebEditLanguage::Html
        );
        assert_eq!(
            WebEditLanguage::from_path(Some(Path::new("styles.scss"))),
            WebEditLanguage::Scss
        );
        assert_eq!(
            WebEditLanguage::from_path(Some(Path::new("component.tsx"))),
            WebEditLanguage::React
        );
        assert_eq!(
            WebEditLanguage::from_path(Some(Path::new("main.py"))),
            WebEditLanguage::Python
        );
        assert_eq!(
            WebEditLanguage::from_path(Some(Path::new("lib.rs"))),
            WebEditLanguage::Rust
        );
    }

    #[test]
    fn does_not_overtype_closing_delimiters_inside_strings() {
        // const x = "a|)"; -> typing ')' must insert literal ')' instead of skipping over existing ')'.
        let js = "const x = \"a)\";";
        let cursor = "const x = \"a".len();
        assert!(compute_char_edit(js, cursor, cursor, ')', WebEditLanguage::TypeScript).is_none());

        let braces = "const s = \"a}b]\";";
        let brace_pos = "const s = \"a".len();
        assert!(
            compute_char_edit(
                braces,
                brace_pos,
                brace_pos,
                '}',
                WebEditLanguage::JavaScript
            )
            .is_none()
        );
        let bracket_pos = "const s = \"a}b".len();
        assert!(
            compute_char_edit(
                braces,
                bracket_pos,
                bracket_pos,
                ']',
                WebEditLanguage::JavaScript
            )
            .is_none()
        );

        // Also inside Angular interpolation string: {{ "a|)" }}
        let interp = "{{ \"a)\" }}";
        let interp_pos = "{{ \"a".len();
        assert!(
            compute_char_edit(
                interp,
                interp_pos,
                interp_pos,
                ')',
                WebEditLanguage::Angular
            )
            .is_none()
        );

        // Outside strings in normal code or interpolation, closing delimiters still overtype.
        let normal_interp = "{{ fn() }}";
        let normal_pos = "{{ fn(".len();
        let overtype = compute_char_edit(
            normal_interp,
            normal_pos,
            normal_pos,
            ')',
            WebEditLanguage::Angular,
        )
        .expect("should overtype outside string");
        assert!(overtype.edits.is_empty());
        assert_eq!((overtype.next_anchor, overtype.next_head), (7, 7));
    }

    #[test]
    fn skips_lexical_scan_for_ordinary_characters_and_ineligible_positions() {
        let mut big = "const item = value;\n".repeat(2000);
        big.push_str("const tail = x");
        let pos = big.len();

        reset_lexical_context_calls();
        for ch in ['a', 'z', '0', ' ', ';', '=', '+', '\n'] {
            assert!(compute_char_edit(&big, pos, pos, ch, WebEditLanguage::TypeScript).is_none());
        }
        // '>' in non-markup languages and mismatched ')' before EOF must skip lexical scan.
        assert!(compute_char_edit(&big, pos, pos, '>', WebEditLanguage::TypeScript).is_none());
        assert!(compute_char_edit(&big, pos, pos, ')', WebEditLanguage::TypeScript).is_none());
        // '(' before an identifier ('x') is rejected by cheap lookahead without scanning.
        assert!(
            compute_char_edit(&big, pos - 1, pos - 1, '(', WebEditLanguage::TypeScript).is_none()
        );
        // '"' right after identifier ('x') is rejected by cheap lookbehind without scanning.
        assert!(compute_char_edit(&big, pos, pos, '"', WebEditLanguage::TypeScript).is_none());
        assert_eq!(lexical_context_calls(), 0);

        // Actual smart-edit candidate performs a single lexical scan.
        let res = compute_char_edit(&big, pos, pos, '(', WebEditLanguage::TypeScript)
            .expect("should auto-close");
        assert_eq!(res.edits.len(), 1);
        assert_eq!(lexical_context_calls(), 1);
    }

    #[test]
    fn block_comment_on_empty_and_whitespace_lines_keeps_delimiter_order() {
        for (lang, expected_empty, expected_indented, cursor_delta) in [
            (WebEditLanguage::Html, "<!--  -->", "    <!--  -->", 5),
            (WebEditLanguage::Angular, "<!--  -->", "    <!--  -->", 5),
            (WebEditLanguage::Css, "/*  */", "    /*  */", 3),
        ] {
            let empty_res = compute_toggle_comment("", 0, 0, lang).unwrap();
            assert_eq!(empty_res.edits.len(), 1);
            assert_eq!(apply_edits("", &empty_res.edits), expected_empty);
            assert_eq!(
                (empty_res.next_anchor, empty_res.next_head),
                (cursor_delta, cursor_delta)
            );
            let untoggle_empty = compute_toggle_comment(
                expected_empty,
                empty_res.next_anchor,
                empty_res.next_head,
                lang,
            )
            .unwrap();
            assert_eq!(apply_edits(expected_empty, &untoggle_empty.edits), "");

            let spaces = "    ";
            let spaces_res = compute_toggle_comment(spaces, 4, 4, lang).unwrap();
            assert_eq!(spaces_res.edits.len(), 1);
            assert_eq!(apply_edits(spaces, &spaces_res.edits), expected_indented);
            assert_eq!(
                (spaces_res.next_anchor, spaces_res.next_head),
                (4 + cursor_delta, 4 + cursor_delta)
            );
            let untoggle_spaces = compute_toggle_comment(
                expected_indented,
                spaces_res.next_anchor,
                spaces_res.next_head,
                lang,
            )
            .unwrap();
            assert_eq!(
                apply_edits(expected_indented, &untoggle_spaces.edits),
                spaces
            );
        }
    }

    #[test]
    fn modern_angular_app_html_supports_control_flow_tags_and_comments() {
        let lang = WebEditLanguage::from_path(Some(Path::new("src/app/app.html")));
        assert_eq!(lang, WebEditLanguage::Html);

        let tag = compute_char_edit("<app-shell", 10, 10, '>', lang).unwrap();
        assert_eq!(
            apply_edits("<app-shell", &tag.edits),
            "<app-shell></app-shell>"
        );

        assert!(compute_char_edit("@if (count ", 11, 11, '>', lang).is_none());
        assert!(compute_char_edit("{{ a ", 5, 5, '>', lang).is_none());

        let block = "@if (ok) {}";
        let enter = compute_enter_edit(block, 10, 10, "\r\n", lang).unwrap();
        assert_eq!(apply_edits(block, &enter.edits), "@if (ok) {\r\n    \r\n}");
    }

    #[test]
    fn auto_closes_pairs_and_wraps_selection_and_skips_strings_comments() {
        let res = compute_char_edit("", 0, 0, '(', WebEditLanguage::TypeScript)
            .expect("should auto-close");
        assert_eq!(apply_edits("", &res.edits), "()");
        assert_eq!((res.next_anchor, res.next_head), (1, 1));

        // Overtype closing bracket.
        let overtype = compute_char_edit("()", 1, 1, ')', WebEditLanguage::TypeScript)
            .expect("should overtype");
        assert!(overtype.edits.is_empty());
        assert_eq!((overtype.next_anchor, overtype.next_head), (2, 2));

        // Wrap reversed selection.
        let wrap = compute_char_edit("hello", 5, 0, '"', WebEditLanguage::TypeScript)
            .expect("should wrap selection");
        assert_eq!(apply_edits("hello", &wrap.edits), "\"hello\"");
        assert_eq!((wrap.next_anchor, wrap.next_head), (6, 1));

        // Conservative inside comment & string.
        assert!(compute_char_edit("// test", 7, 7, '(', WebEditLanguage::TypeScript).is_none());
        assert!(compute_char_edit("\"abc\"", 2, 2, '(', WebEditLanguage::TypeScript).is_none());
    }

    #[test]
    fn auto_closes_html_and_angular_tags_and_skips_void_or_expressions() {
        let res = compute_char_edit(
            "<app-card [title]=\"name\"",
            24,
            24,
            '>',
            WebEditLanguage::Angular,
        )
        .expect("should close Angular component tag");
        assert_eq!(
            apply_edits("<app-card [title]=\"name\"", &res.edits),
            "<app-card [title]=\"name\"></app-card>"
        );
        assert_eq!(res.next_head, 25);

        // Void HTML element is skipped.
        assert!(
            compute_char_edit("<input type=\"text\"", 18, 18, '>', WebEditLanguage::Html).is_none()
        );
        // Self-closing tag is skipped.
        assert!(compute_char_edit("<app-icon /", 11, 11, '>', WebEditLanguage::Angular).is_none());
        // Inside interpolation {{ a > b }} is skipped.
        assert!(compute_char_edit("{{ a ", 5, 5, '>', WebEditLanguage::Angular).is_none());
        // Inside Angular @if (a > b) control-flow condition is skipped.
        assert!(
            compute_char_edit("@if (items.length ", 18, 18, '>', WebEditLanguage::Angular)
                .is_none()
        );
    }

    #[test]
    fn enter_auto_indents_angular_blocks_interpolations_and_tags() {
        let angular_if = "@if (visible) {}";
        let res = compute_enter_edit(angular_if, 15, 15, "\n", WebEditLanguage::Angular)
            .expect("should split block");
        assert_eq!(
            apply_edits(angular_if, &res.edits),
            "@if (visible) {\n    \n}"
        );
        assert_eq!(res.next_head, "@if (visible) {\n    ".len());

        let tag = "    <app-panel></app-panel>";
        let res_tag = compute_enter_edit(tag, 15, 15, "\r\n", WebEditLanguage::Angular)
            .expect("should expand tag pair");
        assert_eq!(
            apply_edits(tag, &res_tag.edits),
            "    <app-panel>\r\n        \r\n    </app-panel>"
        );
    }

    #[test]
    fn ctrl_slash_toggles_comments_for_ts_python_css_and_angular() {
        let ts = "    const á = 1;\r\n    const b = 2;";
        let commented =
            compute_toggle_comment(ts, 4, ts.len(), WebEditLanguage::TypeScript).unwrap();
        let after_ts = apply_edits(ts, &commented.edits);
        assert_eq!(after_ts, "    // const á = 1;\r\n    // const b = 2;");

        let uncommented = compute_toggle_comment(
            &after_ts,
            commented.next_anchor,
            commented.next_head,
            WebEditLanguage::TypeScript,
        )
        .unwrap();
        assert_eq!(apply_edits(&after_ts, &uncommented.edits), ts);

        let angular =
            "    @for (item of items; track item.id) {\n        <span>{{ item }}</span>\n    }";
        let ang_c =
            compute_toggle_comment(angular, 4, angular.len(), WebEditLanguage::Angular).unwrap();
        let ang_after = apply_edits(angular, &ang_c.edits);
        assert_eq!(
            ang_after,
            "    <!-- @for (item of items; track item.id) {\n        <span>{{ item }}</span>\n    } -->"
        );
        let ang_u = compute_toggle_comment(
            &ang_after,
            ang_c.next_anchor,
            ang_c.next_head,
            WebEditLanguage::Angular,
        )
        .unwrap();
        assert_eq!(apply_edits(&ang_after, &ang_u.edits), angular);
    }
}
