//! Pure, dependency-free Emmet abbreviation engine for HTML, Angular, JSX, and CSS/SCSS (`A-027-S01`).
//!
//! Enforces strict input, AST depth, AST node count, multiplier, total expanded node count, and
//! output byte bounds so abbreviation expansion stays predictable and bounded.

use std::ops::Range;

/// Maximum accepted abbreviation length in UTF-8 bytes.
pub const MAX_ABBR_BYTES: usize = 512;
/// Maximum permitted nesting depth for `>` and `(...)` expressions.
pub const MAX_AST_DEPTH: usize = 32;
/// Maximum AST nodes parsed from one abbreviation.
pub const MAX_AST_NODES: usize = 256;
/// Maximum repetition multiplier (`*N`) allowed on a single node or group.
pub const MAX_MULTIPLIER: usize = 100;
/// Maximum total expanded nodes produced across nested multipliers.
pub const MAX_EXPANDED_NODES: usize = 512;
/// Maximum expanded output size in UTF-8 bytes (`64 KiB`).
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Target syntax context determining Emmet grammar and attribute output rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EmmetLanguage {
    Html,
    Angular,
    Jsx,
    Css,
    Scss,
}

/// Formatting options passed to [`expand_abbreviation`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmmetOptions {
    pub indent_unit: String,
    pub base_indent: String,
    pub self_closing_slash: bool,
}

impl Default for EmmetOptions {
    fn default() -> Self {
        Self {
            indent_unit: "    ".to_string(),
            base_indent: String::new(),
            self_closing_slash: false,
        }
    }
}

/// Deterministic Emmet expansion output containing relative UTF-8 cursor stops.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmmetExpansion {
    pub text: String,
    pub tab_stops: Vec<usize>,
    pub primary_cursor: usize,
}

/// Errors produced when parsing, validating bounds, or expanding an Emmet abbreviation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EmmetError {
    EmptyInput,
    InputTooLarge { len: usize, max: usize },
    MaxDepthExceeded { max: usize },
    MaxNodesExceeded { max: usize },
    MultiplierTooLarge { value: usize, max: usize },
    OutputTooLarge { max: usize },
    SyntaxError { offset: usize, message: String },
}

#[derive(Clone, Debug)]
struct HtmlAttr {
    name: String,
    value: Option<String>,
    /// Marks attributes whose value is an empty tab-stop slot (e.g. `href=""`).
    is_tab_stop_slot: bool,
}

#[derive(Clone, Debug)]
struct HtmlElementSpec {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<HtmlAttr>,
    text: Option<String>,
    multiplier: Option<usize>,
}

#[derive(Clone, Debug)]
enum AstItem {
    Element(HtmlElementSpec),
    Group {
        nodes: Vec<AstNode>,
        multiplier: Option<usize>,
    },
}

#[derive(Clone, Debug)]
struct AstNode {
    item: AstItem,
    children: Vec<AstNode>,
}

#[derive(Clone, Copy, Debug)]
struct Numbering {
    index: usize,
    total: usize,
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    ast_nodes: usize,
}

/// Extracts the Emmet abbreviation slice immediately preceding the cursor on the current line.
///
/// Returns `(byte_range_in_line, slice)` or `None` if the cursor does not sit at a candidate token.
pub fn extract_abbreviation_at_cursor(
    line_before_cursor: &str,
    language: EmmetLanguage,
) -> Option<(Range<usize>, &str)> {
    if line_before_cursor.is_empty() {
        return None;
    }

    match language {
        EmmetLanguage::Css | EmmetLanguage::Scss => {
            let bytes = line_before_cursor.as_bytes();
            let mut start = bytes.len();
            while start > 0 {
                let b = bytes[start - 1];
                if b.is_ascii_alphanumeric()
                    || matches!(b, b'-' | b'_' | b'#' | b'.' | b'%' | b'!' | b':')
                {
                    start -= 1;
                } else {
                    break;
                }
            }
            if start == bytes.len() || !line_before_cursor.is_char_boundary(start) {
                return None;
            }
            let slice = &line_before_cursor[start..];
            Some((start..line_before_cursor.len(), slice))
        }
        EmmetLanguage::Html | EmmetLanguage::Angular | EmmetLanguage::Jsx => {
            let (base_offset, tail) = html_tail_outside_tags(line_before_cursor)?;
            if tail.is_empty() {
                return None;
            }
            // Walk backwards respecting balanced `[...]` and `{...}` blocks so spaces inside
            // attributes or text content do not prematurely cut off the abbreviation.
            let mut start = tail.len();
            let mut bracket_depth = 0usize;
            let mut brace_depth = 0usize;
            for (idx, ch) in tail.char_indices().rev() {
                match ch {
                    ']' => {
                        bracket_depth += 1;
                        start = idx;
                    }
                    '[' if bracket_depth > 0 => {
                        bracket_depth -= 1;
                        start = idx;
                    }
                    '}' => {
                        brace_depth += 1;
                        start = idx;
                    }
                    '{' if brace_depth > 0 => {
                        brace_depth -= 1;
                        start = idx;
                    }
                    _ if bracket_depth > 0 || brace_depth > 0 => {
                        start = idx;
                    }
                    c if c.is_whitespace()
                        || matches!(c, '<' | ';' | ',' | '=' | '"' | '\'' | '`') =>
                    {
                        break;
                    }
                    _ => {
                        start = idx;
                    }
                }
            }
            if bracket_depth > 0 || brace_depth > 0 || start == tail.len() {
                return None;
            }
            let slice = &tail[start..];
            let abs_start = base_offset + start;
            Some((abs_start..line_before_cursor.len(), slice))
        }
    }
}

fn html_tail_outside_tags(line: &str) -> Option<(usize, &str)> {
    let mut after_tag = 0usize;
    let mut in_tag = false;
    let mut quote: Option<char> = None;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    let bytes = line.as_bytes();

    for (idx, ch) in line.char_indices() {
        if in_tag {
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
            } else if ch == '"' || ch == '\'' {
                quote = Some(ch);
            } else if ch == '>' {
                in_tag = false;
                after_tag = idx + ch.len_utf8();
            }
        } else {
            match ch {
                '[' => bracket_depth += 1,
                ']' if bracket_depth > 0 => bracket_depth -= 1,
                '{' => brace_depth += 1,
                '}' if brace_depth > 0 => brace_depth -= 1,
                '<' if bracket_depth == 0 && brace_depth == 0 => {
                    let next = bytes.get(idx + 1).copied();
                    if next
                        .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'/' | b'!' | b'?'))
                    {
                        in_tag = true;
                        quote = None;
                    }
                }
                _ => {}
            }
        }
    }

    if in_tag {
        None
    } else {
        Some((after_tag, &line[after_tag..]))
    }
}

/// Expands an HTML, Angular, JSX, or CSS/SCSS Emmet abbreviation into text and cursor positions.
pub fn expand_abbreviation(
    abbr: &str,
    language: EmmetLanguage,
    options: &EmmetOptions,
) -> Result<EmmetExpansion, EmmetError> {
    let trimmed = abbr.trim();
    if trimmed.is_empty() {
        return Err(EmmetError::EmptyInput);
    }
    if trimmed.len() > MAX_ABBR_BYTES {
        return Err(EmmetError::InputTooLarge {
            len: trimmed.len(),
            max: MAX_ABBR_BYTES,
        });
    }

    match language {
        EmmetLanguage::Css | EmmetLanguage::Scss => expand_css_abbreviation(trimmed, options),
        EmmetLanguage::Html | EmmetLanguage::Angular | EmmetLanguage::Jsx => {
            expand_html_abbreviation(trimmed, language, options)
        }
    }
}

fn expand_html_abbreviation(
    abbr: &str,
    language: EmmetLanguage,
    options: &EmmetOptions,
) -> Result<EmmetExpansion, EmmetError> {
    if abbr == "!" || abbr == "html:5" {
        return expand_html5_boilerplate(options);
    }
    if language == EmmetLanguage::Angular
        && let Some(expansion) = expand_angular_shortcut(abbr, options)
    {
        return verify_output_limit(expansion);
    }

    let mut parser = Parser {
        src: abbr,
        pos: 0,
        ast_nodes: 0,
    };
    let roots = parser.parse_sequence(0, false)?;
    if parser.pos < parser.src.len() {
        return Err(EmmetError::SyntaxError {
            offset: parser.pos,
            message: format!("carácter inesperado '{}'", &parser.src[parser.pos..]),
        });
    }
    if roots.is_empty() {
        return Err(EmmetError::EmptyInput);
    }

    let mut renderer = HtmlRenderer {
        language,
        options,
        out: String::new(),
        tab_stops: Vec::new(),
        expanded_nodes: 0,
        first_root: true,
    };
    renderer.render_sequence(&roots, None, 0, None)?;

    let primary_cursor = renderer
        .tab_stops
        .first()
        .copied()
        .unwrap_or(renderer.out.len());
    verify_output_limit(EmmetExpansion {
        text: renderer.out,
        tab_stops: renderer.tab_stops,
        primary_cursor,
    })
}

fn expand_html5_boilerplate(options: &EmmetOptions) -> Result<EmmetExpansion, EmmetError> {
    let b = &options.base_indent;
    let i1 = &options.indent_unit;
    let mut out = String::new();
    let mut stops = Vec::new();
    out.push_str("<!DOCTYPE html>\n");
    out.push_str(b);
    out.push_str("<html lang=\"");
    stops.push(out.len());
    out.push_str("en\">\n");
    out.push_str(b);
    out.push_str("<head>\n");
    out.push_str(b);
    out.push_str(i1);
    out.push_str("<meta charset=\"UTF-8\">\n");
    out.push_str(b);
    out.push_str(i1);
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n");
    out.push_str(b);
    out.push_str(i1);
    out.push_str("<title>");
    stops.push(out.len());
    out.push_str("Document</title>\n");
    out.push_str(b);
    out.push_str("</head>\n");
    out.push_str(b);
    out.push_str("<body>\n");
    out.push_str(b);
    out.push_str(i1);
    let body_stop = out.len();
    out.push('\n');
    out.push_str(b);
    out.push_str("</body>\n");
    out.push_str(b);
    out.push_str("</html>");

    // Place primary cursor right inside <body> for immediate authoring while keeping lang/title stops.
    let mut ordered_stops = vec![body_stop];
    ordered_stops.extend(stops);
    verify_output_limit(EmmetExpansion {
        text: out,
        primary_cursor: body_stop,
        tab_stops: ordered_stops,
    })
}

fn expand_angular_shortcut(abbr: &str, options: &EmmetOptions) -> Option<EmmetExpansion> {
    let b = &options.base_indent;
    let i1 = &options.indent_unit;
    match abbr {
        "ngfor" | "ng-for" => {
            let mut out = format!("{b}@for (item of items; track item.id) {{\n{b}{i1}");
            let stop = out.len();
            out.push_str(&format!("\n{b}}}"));
            Some(EmmetExpansion {
                text: out,
                tab_stops: vec![stop],
                primary_cursor: stop,
            })
        }
        "ngif" | "ng-if" => {
            let mut out = format!("{b}@if (condition) {{\n{b}{i1}");
            let stop = out.len();
            out.push_str(&format!("\n{b}}}"));
            Some(EmmetExpansion {
                text: out,
                tab_stops: vec![stop],
                primary_cursor: stop,
            })
        }
        _ => None,
    }
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn consume_char(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.pos += expected.len_utf8();
            true
        } else {
            false
        }
    }

    fn parse_sequence(
        &mut self,
        base_depth: usize,
        in_group: bool,
    ) -> Result<Vec<AstNode>, EmmetError> {
        if base_depth > MAX_AST_DEPTH {
            return Err(EmmetError::MaxDepthExceeded { max: MAX_AST_DEPTH });
        }
        let mut frames: Vec<Vec<AstNode>> = vec![Vec::new()];

        loop {
            let current_depth = base_depth + frames.len() - 1;
            if current_depth > MAX_AST_DEPTH {
                return Err(EmmetError::MaxDepthExceeded { max: MAX_AST_DEPTH });
            }
            self.ast_nodes += 1;
            if self.ast_nodes > MAX_AST_NODES {
                return Err(EmmetError::MaxNodesExceeded { max: MAX_AST_NODES });
            }

            let item = if self.consume_char('(') {
                let nodes = self.parse_sequence(current_depth + 1, true)?;
                if !self.consume_char(')') {
                    return Err(EmmetError::SyntaxError {
                        offset: self.pos,
                        message: "falta ')' de cierre".into(),
                    });
                }
                let multiplier = self.parse_optional_multiplier()?;
                AstItem::Group { nodes, multiplier }
            } else {
                AstItem::Element(self.parse_element()?)
            };

            frames
                .last_mut()
                .expect("at least root frame")
                .push(AstNode {
                    item,
                    children: Vec::new(),
                });

            if self.consume_char('>') {
                if self.peek().is_none() || (in_group && self.peek() == Some(')')) {
                    return Err(EmmetError::SyntaxError {
                        offset: self.pos,
                        message: "se esperaba un hijo después de '>'".into(),
                    });
                }
                if base_depth + frames.len() > MAX_AST_DEPTH {
                    return Err(EmmetError::MaxDepthExceeded { max: MAX_AST_DEPTH });
                }
                frames.push(Vec::new());
                continue;
            }

            if self.consume_char('^') {
                let mut climbs = 1usize;
                while self.consume_char('^') {
                    climbs += 1;
                }
                for _ in 0..climbs {
                    if frames.len() > 1 {
                        let children = frames.pop().expect("non-empty frame stack");
                        frames
                            .last_mut()
                            .expect("parent frame")
                            .last_mut()
                            .expect("parent node")
                            .children
                            .extend(children);
                    }
                }
                let _ = self.consume_char('+');
                if self.peek().is_none() || (in_group && self.peek() == Some(')')) {
                    break;
                }
                continue;
            }

            if self.consume_char('+') {
                if self.peek().is_none() || (in_group && self.peek() == Some(')')) {
                    return Err(EmmetError::SyntaxError {
                        offset: self.pos,
                        message: "se esperaba un hermano después de '+'".into(),
                    });
                }
                continue;
            }

            break;
        }

        while frames.len() > 1 {
            let children = frames.pop().expect("non-empty frame stack");
            frames
                .last_mut()
                .expect("parent frame")
                .last_mut()
                .expect("parent node")
                .children
                .extend(children);
        }
        Ok(frames.pop().expect("root frame"))
    }

    fn parse_element(&mut self) -> Result<HtmlElementSpec, EmmetError> {
        let start = self.pos;
        let tag = self.parse_tag_name();
        let mut id = None;
        let mut classes = Vec::new();
        let mut attrs = Vec::new();
        let mut text = None;

        loop {
            match self.peek() {
                Some('#') => {
                    self.pos += 1;
                    let val = self.parse_ident("identificador después de '#'")?;
                    id = Some(val);
                }
                Some('.') => {
                    self.pos += 1;
                    let val = self.parse_ident("clase después de '.'")?;
                    classes.push(val);
                }
                Some('[') => {
                    self.parse_attr_block(&mut attrs)?;
                }
                Some('{') => {
                    text = Some(self.parse_text_block()?);
                }
                _ => break,
            }
        }

        if tag.is_none() && id.is_none() && classes.is_empty() && attrs.is_empty() && text.is_none()
        {
            return Err(EmmetError::SyntaxError {
                offset: start,
                message: "se esperaba un selector HTML válido".into(),
            });
        }

        let multiplier = self.parse_optional_multiplier()?;
        if text.is_none() && self.peek() == Some('{') {
            text = Some(self.parse_text_block()?);
        }
        Ok(HtmlElementSpec {
            tag,
            id,
            classes,
            attrs,
            text,
            multiplier,
        })
    }

    fn parse_tag_name(&mut self) -> Option<String> {
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ':' | '$') {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        if self.pos > start {
            Some(self.src[start..self.pos].to_string())
        } else {
            None
        }
    }

    fn parse_ident(&mut self, context: &str) -> Result<String, EmmetError> {
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '$' | '@') {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(EmmetError::SyntaxError {
                offset: start,
                message: format!("falta {context}"),
            });
        }
        Ok(self.src[start..self.pos].to_string())
    }

    fn parse_attr_block(&mut self, out: &mut Vec<HtmlAttr>) -> Result<(), EmmetError> {
        self.pos += 1; // '['
        loop {
            while self.peek().is_some_and(char::is_whitespace) {
                self.pos += 1;
            }
            if self.consume_char(']') {
                return Ok(());
            }
            if self.peek().is_none() {
                return Err(EmmetError::SyntaxError {
                    offset: self.pos,
                    message: "bloque de atributos '[' sin cierre ']'".into(),
                });
            }
            let name_start = self.pos;
            // Support Angular bindings such as `[ngClass]`, `(click)`, `[(ngModel)]`, `@if`.
            let mut inner_bracket = 0usize;
            while let Some(ch) = self.peek() {
                if ch == '[' {
                    inner_bracket += 1;
                    self.pos += 1;
                } else if ch == ']' && inner_bracket > 0 {
                    inner_bracket -= 1;
                    self.pos += 1;
                } else if inner_bracket == 0 && (ch.is_whitespace() || matches!(ch, '=' | ']')) {
                    break;
                } else {
                    self.pos += ch.len_utf8();
                }
            }
            if self.pos == name_start {
                return Err(EmmetError::SyntaxError {
                    offset: name_start,
                    message: "nombre de atributo vacío".into(),
                });
            }
            let name = self.src[name_start..self.pos].to_string();
            let value = if self.consume_char('=') {
                Some(self.parse_attr_value()?)
            } else {
                None
            };
            out.push(HtmlAttr {
                name,
                value,
                is_tab_stop_slot: false,
            });
        }
    }

    fn parse_attr_value(&mut self) -> Result<String, EmmetError> {
        let quote = match self.peek() {
            Some(q @ ('"' | '\'')) => {
                self.pos += 1;
                Some(q)
            }
            _ => None,
        };
        let start = self.pos;
        if let Some(q) = quote {
            while let Some(ch) = self.peek() {
                if ch == q {
                    let val = self.src[start..self.pos].to_string();
                    self.pos += 1;
                    return Ok(val);
                }
                self.pos += ch.len_utf8();
            }
            return Err(EmmetError::SyntaxError {
                offset: start,
                message: "valor de atributo entrecomillado sin cerrar".into(),
            });
        }
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() || ch == ']' {
                break;
            }
            self.pos += ch.len_utf8();
        }
        Ok(self.src[start..self.pos].to_string())
    }

    fn parse_text_block(&mut self) -> Result<String, EmmetError> {
        self.pos += 1; // '{'
        let start = self.pos;
        let mut depth = 1usize;
        while let Some(ch) = self.peek() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        let txt = self.src[start..self.pos].to_string();
                        self.pos += 1;
                        return Ok(txt);
                    }
                }
                _ => {}
            }
            self.pos += ch.len_utf8();
        }
        Err(EmmetError::SyntaxError {
            offset: start,
            message: "bloque de texto '{' sin cierre '}'".into(),
        })
    }

    fn parse_optional_multiplier(&mut self) -> Result<Option<usize>, EmmetError> {
        if !self.consume_char('*') {
            return Ok(None);
        }
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(EmmetError::SyntaxError {
                offset: start,
                message: "se esperaba un multiplicador numérico después de '*'".into(),
            });
        }
        let value = self.src[start..self.pos].parse::<usize>().map_err(|_| {
            EmmetError::MultiplierTooLarge {
                value: usize::MAX,
                max: MAX_MULTIPLIER,
            }
        })?;
        if value == 0 {
            return Err(EmmetError::SyntaxError {
                offset: start,
                message: "el multiplicador '*' debe ser al menos 1".into(),
            });
        }
        if value > MAX_MULTIPLIER {
            return Err(EmmetError::MultiplierTooLarge {
                value,
                max: MAX_MULTIPLIER,
            });
        }
        Ok(Some(value))
    }
}

struct HtmlRenderer<'a> {
    language: EmmetLanguage,
    options: &'a EmmetOptions,
    out: String,
    tab_stops: Vec<usize>,
    expanded_nodes: usize,
    first_root: bool,
}

impl<'a> HtmlRenderer<'a> {
    fn check_budget(&self) -> Result<(), EmmetError> {
        if self.out.len() > MAX_OUTPUT_BYTES {
            return Err(EmmetError::OutputTooLarge {
                max: MAX_OUTPUT_BYTES,
            });
        }
        if self.expanded_nodes > MAX_EXPANDED_NODES {
            return Err(EmmetError::MaxNodesExceeded {
                max: MAX_EXPANDED_NODES,
            });
        }
        Ok(())
    }

    fn push_newline_indent(&mut self, depth: usize) -> Result<(), EmmetError> {
        self.out.push('\n');
        self.out.push_str(&self.options.base_indent);
        for _ in 0..depth {
            self.out.push_str(&self.options.indent_unit);
        }
        self.check_budget()
    }

    fn render_sequence(
        &mut self,
        nodes: &[AstNode],
        parent_tag: Option<&str>,
        depth: usize,
        inherited_num: Option<Numbering>,
    ) -> Result<(), EmmetError> {
        for node in nodes {
            self.render_node(node, parent_tag, depth, inherited_num)?;
        }
        Ok(())
    }

    fn render_node(
        &mut self,
        node: &AstNode,
        parent_tag: Option<&str>,
        depth: usize,
        inherited_num: Option<Numbering>,
    ) -> Result<(), EmmetError> {
        match &node.item {
            AstItem::Group { nodes, multiplier } => {
                let count = multiplier.unwrap_or(1);
                for idx in 1..=count {
                    let num = if multiplier.is_some() {
                        Some(Numbering {
                            index: idx,
                            total: count,
                        })
                    } else {
                        inherited_num
                    };
                    self.render_sequence(nodes, parent_tag, depth, num)?;
                }
                if !node.children.is_empty() {
                    self.render_sequence(&node.children, parent_tag, depth, inherited_num)?;
                }
                Ok(())
            }
            AstItem::Element(spec) => {
                let count = spec.multiplier.unwrap_or(1);
                for idx in 1..=count {
                    let num = if spec.multiplier.is_some() {
                        Some(Numbering {
                            index: idx,
                            total: count,
                        })
                    } else {
                        inherited_num
                    };
                    self.render_single_element(spec, &node.children, parent_tag, depth, num)?;
                }
                Ok(())
            }
        }
    }

    fn render_single_element(
        &mut self,
        spec: &HtmlElementSpec,
        children: &[AstNode],
        parent_tag: Option<&str>,
        depth: usize,
        num: Option<Numbering>,
    ) -> Result<(), EmmetError> {
        self.expanded_nodes += 1;
        self.check_budget()?;

        if self.first_root {
            // The first line starts directly at the editor cursor (already indented);
            // continuation lines apply `base_indent` + nesting indentation.
            self.first_root = false;
        } else {
            self.push_newline_indent(depth)?;
        }

        let (resolved_tag, default_attrs, default_text) =
            resolve_tag_and_defaults(spec.tag.as_deref(), parent_tag, num);
        let tag_lower = resolved_tag.to_ascii_lowercase();
        let is_void = is_void_html_tag(&tag_lower);

        self.out.push('<');
        self.out.push_str(&resolved_tag);

        if let Some(id_raw) = &spec.id {
            let expanded = apply_numbering(id_raw, num);
            self.out.push_str(" id=\"");
            self.out.push_str(&expanded);
            self.out.push('"');
        }

        if !spec.classes.is_empty() {
            let attr_name = if self.language == EmmetLanguage::Jsx {
                "className"
            } else {
                "class"
            };
            self.out.push(' ');
            self.out.push_str(attr_name);
            self.out.push_str("=\"");
            for (ix, cls) in spec.classes.iter().enumerate() {
                if ix > 0 {
                    self.out.push(' ');
                }
                self.out.push_str(&apply_numbering(cls, num));
            }
            self.out.push('"');
        }

        let mut merged_attrs = merge_attributes(default_attrs, &spec.attrs, num);
        for attr in merged_attrs.drain(..) {
            self.out.push(' ');
            self.out.push_str(&attr.name);
            if let Some(val) = attr.value {
                self.out.push_str("=\"");
                if attr.is_tab_stop_slot && val.is_empty() {
                    self.tab_stops.push(self.out.len());
                } else {
                    self.out.push_str(&val);
                    if attr.is_tab_stop_slot {
                        self.tab_stops.push(self.out.len());
                    }
                }
                self.out.push('"');
            }
        }

        if is_void {
            if self.options.self_closing_slash || self.language == EmmetLanguage::Jsx {
                self.out.push_str(" />");
            } else {
                self.out.push('>');
            }
            return self.check_budget();
        }

        self.out.push('>');

        if !children.is_empty() {
            self.render_sequence(children, Some(&tag_lower), depth + 1, num)?;
            self.push_newline_indent(depth)?;
        } else if let Some(txt) = spec.text.as_deref().or(default_text.as_deref()) {
            let rendered_txt = apply_numbering(txt, num);
            self.out.push_str(&rendered_txt);
            self.tab_stops.push(self.out.len());
        } else {
            self.tab_stops.push(self.out.len());
        }

        self.out.push_str("</");
        self.out.push_str(&resolved_tag);
        self.out.push('>');
        self.check_budget()
    }
}

fn resolve_tag_and_defaults(
    raw_tag: Option<&str>,
    parent_tag: Option<&str>,
    num: Option<Numbering>,
) -> (String, Vec<HtmlAttr>, Option<String>) {
    let implicit_tag = match parent_tag {
        Some("ul" | "ol") => "li",
        Some("table" | "tbody" | "thead" | "tfoot") => "tr",
        Some("tr") => "td",
        Some("select") => "option",
        _ => "div",
    };

    let Some(raw) = raw_tag else {
        return (implicit_tag.to_string(), Vec::new(), None);
    };

    match raw {
        "a" => (
            "a".into(),
            vec![HtmlAttr {
                name: "href".into(),
                value: Some(String::new()),
                is_tab_stop_slot: true,
            }],
            None,
        ),
        "img" => (
            "img".into(),
            vec![
                HtmlAttr {
                    name: "src".into(),
                    value: Some(String::new()),
                    is_tab_stop_slot: true,
                },
                HtmlAttr {
                    name: "alt".into(),
                    value: Some(String::new()),
                    is_tab_stop_slot: true,
                },
            ],
            None,
        ),
        "link" | "link:css" => (
            "link".into(),
            vec![
                HtmlAttr {
                    name: "rel".into(),
                    value: Some("stylesheet".into()),
                    is_tab_stop_slot: false,
                },
                HtmlAttr {
                    name: "href".into(),
                    value: Some("style.css".into()),
                    is_tab_stop_slot: true,
                },
            ],
            None,
        ),
        "script:src" => (
            "script".into(),
            vec![HtmlAttr {
                name: "src".into(),
                value: Some(String::new()),
                is_tab_stop_slot: true,
            }],
            None,
        ),
        "inp" | "input" | "input:text" => (
            "input".into(),
            vec![HtmlAttr {
                name: "type".into(),
                value: Some("text".into()),
                is_tab_stop_slot: true,
            }],
            None,
        ),
        "input:email" => (
            "input".into(),
            vec![HtmlAttr {
                name: "type".into(),
                value: Some("email".into()),
                is_tab_stop_slot: false,
            }],
            None,
        ),
        "input:password" | "input:pwd" => (
            "input".into(),
            vec![HtmlAttr {
                name: "type".into(),
                value: Some("password".into()),
                is_tab_stop_slot: false,
            }],
            None,
        ),
        "input:checkbox" | "input:c" => (
            "input".into(),
            vec![HtmlAttr {
                name: "type".into(),
                value: Some("checkbox".into()),
                is_tab_stop_slot: false,
            }],
            None,
        ),
        "input:radio" | "input:r" => (
            "input".into(),
            vec![HtmlAttr {
                name: "type".into(),
                value: Some("radio".into()),
                is_tab_stop_slot: false,
            }],
            None,
        ),
        "input:submit" | "input:s" => (
            "input".into(),
            vec![
                HtmlAttr {
                    name: "type".into(),
                    value: Some("submit".into()),
                    is_tab_stop_slot: false,
                },
                HtmlAttr {
                    name: "value".into(),
                    value: Some(String::new()),
                    is_tab_stop_slot: true,
                },
            ],
            None,
        ),
        "btn" | "button:b" => (
            "button".into(),
            vec![HtmlAttr {
                name: "type".into(),
                value: Some("button".into()),
                is_tab_stop_slot: false,
            }],
            None,
        ),
        "btn:submit" | "button:s" => (
            "button".into(),
            vec![HtmlAttr {
                name: "type".into(),
                value: Some("submit".into()),
                is_tab_stop_slot: false,
            }],
            None,
        ),
        "form:get" => (
            "form".into(),
            vec![
                HtmlAttr {
                    name: "action".into(),
                    value: Some(String::new()),
                    is_tab_stop_slot: true,
                },
                HtmlAttr {
                    name: "method".into(),
                    value: Some("get".into()),
                    is_tab_stop_slot: false,
                },
            ],
            None,
        ),
        "form:post" => (
            "form".into(),
            vec![
                HtmlAttr {
                    name: "action".into(),
                    value: Some(String::new()),
                    is_tab_stop_slot: true,
                },
                HtmlAttr {
                    name: "method".into(),
                    value: Some("post".into()),
                    is_tab_stop_slot: false,
                },
            ],
            None,
        ),
        other => (apply_numbering(other, num), Vec::new(), None),
    }
}

fn merge_attributes(
    defaults: Vec<HtmlAttr>,
    explicit: &[HtmlAttr],
    num: Option<Numbering>,
) -> Vec<HtmlAttr> {
    let mut merged = defaults;
    for attr in explicit {
        let name = apply_numbering(&attr.name, num);
        let value = attr.value.as_ref().map(|v| apply_numbering(v, num));
        let is_slot = value.as_deref() == Some("");
        if let Some(existing) = merged
            .iter_mut()
            .find(|d| d.name.eq_ignore_ascii_case(&name))
        {
            existing.value = value;
            existing.is_tab_stop_slot = is_slot;
        } else {
            merged.push(HtmlAttr {
                name,
                value,
                is_tab_stop_slot: is_slot,
            });
        }
    }
    merged
}

fn is_void_html_tag(tag_lower: &str) -> bool {
    matches!(
        tag_lower,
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

fn apply_numbering(input: &str, num: Option<Numbering>) -> String {
    let Some(n) = num else {
        return input.to_string();
    };
    if !input.contains('$') {
        return input.to_string();
    }

    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 4);
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            let mut pad = 0usize;
            while i < bytes.len() && bytes[i] == b'$' {
                pad += 1;
                i += 1;
            }
            let mut reverse = false;
            let mut base = 1usize;
            if i < bytes.len() && bytes[i] == b'@' {
                i += 1;
                if i < bytes.len() && bytes[i] == b'-' {
                    reverse = true;
                    i += 1;
                }
                let num_start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i > num_start
                    && let Ok(parsed) = input[num_start..i].parse::<usize>()
                {
                    base = parsed;
                }
            }
            let val = if reverse {
                base.saturating_add(n.total.saturating_sub(n.index))
            } else {
                base.saturating_add(n.index.saturating_sub(1))
            };
            out.push_str(&format!("{val:0pad$}"));
        } else {
            let ch = input[i..].chars().next().expect("valid utf8 boundary");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn expand_css_abbreviation(
    abbr: &str,
    _options: &EmmetOptions,
) -> Result<EmmetExpansion, EmmetError> {
    let (core, important) = if let Some(stripped) = abbr.strip_suffix('!') {
        (stripped, true)
    } else {
        (abbr, false)
    };
    if core.is_empty() {
        return Err(EmmetError::SyntaxError {
            offset: 0,
            message: "abreviatura CSS vacía antes de '!'".into(),
        });
    }

    let suffix = if important { " !important;" } else { ";" };

    // 1) Exact keyword shortcuts (layout, display, alignment, overflow, typography, cursor)
    if let Some((prop, val)) = lookup_css_exact(core) {
        let mut out = format!("{prop}: {val}");
        let cursor = out.len();
        out.push_str(suffix);
        return verify_output_limit(EmmetExpansion {
            text: out,
            tab_stops: vec![cursor],
            primary_cursor: cursor,
        });
    }

    // 2) Hex color patterns like `bgc#fff`, `c#333`, `c#0`, `bd1-s#ccc`
    if let Some((prop, rest)) = match_css_prefix(
        core,
        &[
            ("bgc#", "background-color"),
            ("c#", "color"),
            ("bg#", "background"),
        ],
    ) {
        let color = expand_css_hex(rest).ok_or_else(|| EmmetError::SyntaxError {
            offset: core.len().saturating_sub(rest.len()),
            message: format!("color hexadecimal inválido '#{rest}'"),
        })?;
        let mut out = format!("{prop}: {color}");
        let cursor = out.len();
        out.push_str(suffix);
        return verify_output_limit(EmmetExpansion {
            text: out,
            tab_stops: vec![cursor],
            primary_cursor: cursor,
        });
    }

    // 3) Property prefix + optional numeric/multi-value argument (`m10`, `p10-20`, `w100p`, `fz1.2r`, `z10`)
    if let Some((prop, val_raw, unitless)) = match_css_property_prefix(core) {
        if val_raw.is_empty() {
            let mut out = format!("{prop}: ");
            let cursor = out.len();
            out.push_str(suffix);
            return verify_output_limit(EmmetExpansion {
                text: out,
                tab_stops: vec![cursor],
                primary_cursor: cursor,
            });
        }
        if let Some(formatted_vals) = parse_css_values(val_raw, unitless) {
            let mut out = format!("{prop}: {formatted_vals}");
            let cursor = out.len();
            out.push_str(suffix);
            return verify_output_limit(EmmetExpansion {
                text: out,
                tab_stops: vec![cursor],
                primary_cursor: cursor,
            });
        }
    }

    Err(EmmetError::SyntaxError {
        offset: 0,
        message: format!("abreviatura CSS desconocida: '{abbr}'"),
    })
}

fn lookup_css_exact(core: &str) -> Option<(&'static str, &'static str)> {
    Some(match core {
        "df" | "d:f" => ("display", "flex"),
        "dg" | "d:g" => ("display", "grid"),
        "db" | "d:b" => ("display", "block"),
        "di" | "d:i" => ("display", "inline"),
        "dib" | "d:ib" => ("display", "inline-block"),
        "dn" | "d:n" => ("display", "none"),
        "fdc" => ("flex-direction", "column"),
        "fdr" => ("flex-direction", "row"),
        "fxw" => ("flex-wrap", "wrap"),
        "fx1" => ("flex", "1"),
        "jcc" => ("justify-content", "center"),
        "jcsb" => ("justify-content", "space-between"),
        "jcsa" => ("justify-content", "space-around"),
        "jcfs" => ("justify-content", "flex-start"),
        "jcfe" => ("justify-content", "flex-end"),
        "aic" => ("align-items", "center"),
        "aifs" => ("align-items", "flex-start"),
        "aife" => ("align-items", "flex-end"),
        "ais" => ("align-items", "stretch"),
        "pos" | "posr" | "pos:r" => ("position", "relative"),
        "posa" | "pos:a" => ("position", "absolute"),
        "posf" | "pos:f" => ("position", "fixed"),
        "poss" | "pos:s" => ("position", "sticky"),
        "bxz" => ("box-sizing", "border-box"),
        "tac" => ("text-align", "center"),
        "tal" => ("text-align", "left"),
        "tar" => ("text-align", "right"),
        "tdn" => ("text-decoration", "none"),
        "ovh" => ("overflow", "hidden"),
        "ova" => ("overflow", "auto"),
        "ovs" => ("overflow", "scroll"),
        "curp" => ("cursor", "pointer"),
        "trs" => ("transition", "all 0.2s ease"),
        "bdn" => ("border", "none"),
        "outn" => ("outline", "none"),
        "m0-a" | "m0a" => ("margin", "0 auto"),
        _ => return None,
    })
}

fn match_css_prefix<'a>(
    core: &'a str,
    prefixes: &[(&'static str, &'static str)],
) -> Option<(&'static str, &'a str)> {
    for &(prefix, prop) in prefixes {
        if let Some(rest) = core.strip_prefix(prefix) {
            return Some((prop, rest));
        }
    }
    None
}

fn match_css_property_prefix(core: &str) -> Option<(&'static str, &str, bool)> {
    // Longer prefixes MUST come before shorter prefixes (`miw` before `m`, `bgc` before `b`, etc.).
    const TABLE: &[(&str, &str, bool)] = &[
        ("bdrs", "border-radius", false),
        ("bgc", "background-color", false),
        ("miw", "min-width", false),
        ("maw", "max-width", false),
        ("mih", "min-height", false),
        ("mah", "max-height", false),
        ("gap", "gap", false),
        ("fz", "font-size", false),
        ("fw", "font-weight", true),
        ("lh", "line-height", true),
        ("mt", "margin-top", false),
        ("mr", "margin-right", false),
        ("mb", "margin-bottom", false),
        ("ml", "margin-left", false),
        ("mx", "margin-inline", false),
        ("my", "margin-block", false),
        ("pt", "padding-top", false),
        ("pr", "padding-right", false),
        ("pb", "padding-bottom", false),
        ("pl", "padding-left", false),
        ("px", "padding-inline", false),
        ("py", "padding-block", false),
        ("op", "opacity", true),
        ("bd", "border", false),
        ("bg", "background", false),
        ("m", "margin", false),
        ("p", "padding", false),
        ("w", "width", false),
        ("h", "height", false),
        ("t", "top", false),
        ("r", "right", false),
        ("b", "bottom", false),
        ("l", "left", false),
        ("z", "z-index", true),
        ("c", "color", false),
    ];

    for &(prefix, prop, unitless) in TABLE {
        if let Some(rest) = core.strip_prefix(prefix)
            && (rest.is_empty()
                || rest.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '.' | ':')))
        {
            let cleaned = rest.strip_prefix(':').unwrap_or(rest);
            return Some((prop, cleaned, unitless));
        }
    }
    None
}

fn expand_css_hex(hex: &str) -> Option<String> {
    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        1 => Some(format!("#{}", hex.repeat(6))),
        2 => Some(format!("#{}", hex.repeat(3))),
        3 | 4 | 6 | 8 => Some(format!("#{hex}")),
        _ => None,
    }
}

fn parse_css_values(raw: &str, unitless: bool) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut parts = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let start = i;
        if bytes[i] == b'-' {
            i += 1;
        }
        let mut has_digit = false;
        let mut has_dot = false;
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_digit() {
                has_digit = true;
                i += 1;
            } else if b == b'.' && !has_dot {
                has_dot = true;
                i += 1;
            } else {
                break;
            }
        }
        if !has_digit {
            return None;
        }
        let num_str = &raw[start..i];
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit_raw = &raw[unit_start..i];
        let formatted = format_css_number(num_str, unit_raw, unitless)?;
        parts.push(formatted);
        if i < bytes.len() {
            if bytes[i] == b'-' {
                i += 1;
                if i == bytes.len() {
                    return None;
                }
            } else {
                return None;
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

fn format_css_number(num_raw: &str, unit_raw: &str, unitless: bool) -> Option<String> {
    let normalized_num = if let Some(rest) = num_raw.strip_prefix("-.") {
        format!("-0.{rest}")
    } else if let Some(rest) = num_raw.strip_prefix('.') {
        format!("0.{rest}")
    } else {
        num_raw.to_string()
    };

    let unit = match unit_raw {
        "" => {
            if unitless || normalized_num == "0" || normalized_num == "-0" {
                ""
            } else if normalized_num.contains('.') {
                "em"
            } else {
                "px"
            }
        }
        "p" => "%",
        "e" => "em",
        "r" => "rem",
        "x" | "px" => "px",
        "vh" => "vh",
        "vw" => "vw",
        "s" => "s",
        "ms" => "ms",
        "deg" => "deg",
        _ => return None,
    };

    Some(format!("{normalized_num}{unit}"))
}

fn verify_output_limit(expansion: EmmetExpansion) -> Result<EmmetExpansion, EmmetError> {
    if expansion.text.len() > MAX_OUTPUT_BYTES {
        return Err(EmmetError::OutputTooLarge {
            max: MAX_OUTPUT_BYTES,
        });
    }
    debug_assert!(expansion.text.is_char_boundary(expansion.primary_cursor));
    debug_assert!(
        expansion
            .tab_stops
            .iter()
            .all(|&pos| expansion.text.is_char_boundary(pos))
    );
    Ok(expansion)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_nesting_siblings_climb_up_and_grouping() {
        let opts = EmmetOptions::default();
        let exp = expand_abbreviation(
            "div#app>header.bar>h1{Título}^main>(section.card*2>h2.title-$+p{Ítem $@3})^^footer",
            EmmetLanguage::Html,
            &opts,
        )
        .unwrap();

        assert!(exp.text.starts_with("<div id=\"app\">"));
        assert!(
            exp.text
                .contains("<header class=\"bar\">\n        <h1>Título</h1>\n    </header>")
        );
        assert!(exp.text.contains("<h2 class=\"title-1\"></h2>"));
        assert!(exp.text.contains("<p>Ítem 3</p>"));
        assert!(exp.text.contains("<h2 class=\"title-2\"></h2>"));
        assert!(exp.text.contains("<p>Ítem 4</p>"));
        assert!(exp.text.ends_with("</div>\n<footer></footer>"));
        assert!(exp.text.is_char_boundary(exp.primary_cursor));
    }

    #[test]
    fn html5_boilerplate_and_implicit_tags_and_numbering_modifiers() {
        let opts = EmmetOptions::default();
        let doc = expand_abbreviation("!", EmmetLanguage::Html, &opts).unwrap();
        assert!(doc.text.starts_with("<!DOCTYPE html>\n<html lang=\"en\">"));
        assert!(doc.text.contains("<meta name=\"viewport\""));
        assert_eq!(&doc.text[doc.primary_cursor..doc.primary_cursor + 1], "\n");

        let list =
            expand_abbreviation("ul>.row-$$$@-*3{Elem $}", EmmetLanguage::Html, &opts).unwrap();
        assert!(list.text.contains("<li class=\"row-003\">Elem 1</li>"));
        assert!(list.text.contains("<li class=\"row-002\">Elem 2</li>"));
        assert!(list.text.contains("<li class=\"row-001\">Elem 3</li>"));
    }

    #[test]
    fn angular_and_jsx_and_void_tag_behaviors() {
        let opts = EmmetOptions::default();
        let ng = expand_abbreviation(
            "button.btn[(click)=save() type=button]{Guardar}",
            EmmetLanguage::Angular,
            &opts,
        )
        .unwrap();
        assert_eq!(
            ng.text,
            "<button class=\"btn\" (click)=\"save()\" type=\"button\">Guardar</button>"
        );

        let ngfor = expand_abbreviation("ngfor", EmmetLanguage::Angular, &opts).unwrap();
        assert!(
            ngfor
                .text
                .starts_with("@for (item of items; track item.id) {")
        );

        let ng_interp =
            expand_abbreviation("p{{{ title }}}", EmmetLanguage::Angular, &opts).unwrap();
        assert_eq!(ng_interp.text, "<p>{{ title }}</p>");

        let jsx =
            expand_abbreviation("div.card>img+input:email", EmmetLanguage::Jsx, &opts).unwrap();
        assert!(jsx.text.contains("<div className=\"card\">"));
        assert!(jsx.text.contains("<img src=\"\" alt=\"\" />"));
        assert!(jsx.text.contains("<input type=\"email\" />"));
    }

    #[test]
    fn css_and_scss_abbreviations_and_unknown_rejection() {
        let opts = EmmetOptions::default();
        assert_eq!(
            expand_abbreviation("df", EmmetLanguage::Css, &opts)
                .unwrap()
                .text,
            "display: flex;"
        );
        assert_eq!(
            expand_abbreviation("m10-20", EmmetLanguage::Css, &opts)
                .unwrap()
                .text,
            "margin: 10px 20px;"
        );
        assert_eq!(
            expand_abbreviation("w100p", EmmetLanguage::Css, &opts)
                .unwrap()
                .text,
            "width: 100%;"
        );
        assert_eq!(
            expand_abbreviation("fz1.25r!", EmmetLanguage::Scss, &opts)
                .unwrap()
                .text,
            "font-size: 1.25rem !important;"
        );
        assert_eq!(
            expand_abbreviation("bgc#0", EmmetLanguage::Css, &opts)
                .unwrap()
                .text,
            "background-color: #000000;"
        );
        assert_eq!(
            expand_abbreviation("z10", EmmetLanguage::Css, &opts)
                .unwrap()
                .text,
            "z-index: 10;"
        );
        assert!(matches!(
            expand_abbreviation("foobar", EmmetLanguage::Css, &opts),
            Err(EmmetError::SyntaxError { .. })
        ));
    }

    #[test]
    fn cursor_extraction_handles_unicode_prefixes_and_blocks() {
        let html_line = "    <span>Hola ☕</span> ul>.item[data-x=\"a b\"]";
        let (range, abbr) = extract_abbreviation_at_cursor(html_line, EmmetLanguage::Html).unwrap();
        assert_eq!(abbr, "ul>.item[data-x=\"a b\"]");
        assert_eq!(&html_line[range], "ul>.item[data-x=\"a b\"]");

        let after_tag = "<p>div>a";
        let (trange, tabbr) =
            extract_abbreviation_at_cursor(after_tag, EmmetLanguage::Html).unwrap();
        assert_eq!(tabbr, "div>a");
        assert_eq!(&after_tag[trange], "div>a");

        assert!(extract_abbreviation_at_cursor("<div>", EmmetLanguage::Html).is_none());
        assert!(extract_abbreviation_at_cursor("<div class=\"foo", EmmetLanguage::Html).is_none());

        let css_line = "  background: none; df!";
        let (crange, cabbr) = extract_abbreviation_at_cursor(css_line, EmmetLanguage::Css).unwrap();
        assert_eq!(cabbr, "df!");
        assert_eq!(&css_line[crange], "df!");
    }

    #[test]
    fn enforces_input_depth_multiplier_node_and_output_limits() {
        let opts = EmmetOptions::default();

        assert_eq!(
            expand_abbreviation("   ", EmmetLanguage::Html, &opts),
            Err(EmmetError::EmptyInput)
        );

        let huge_input = "a".repeat(MAX_ABBR_BYTES + 1);
        assert_eq!(
            expand_abbreviation(&huge_input, EmmetLanguage::Html, &opts),
            Err(EmmetError::InputTooLarge {
                len: MAX_ABBR_BYTES + 1,
                max: MAX_ABBR_BYTES
            })
        );

        let deep_chain = vec!["div"; MAX_AST_DEPTH + 2].join(">");
        assert_eq!(
            expand_abbreviation(&deep_chain, EmmetLanguage::Html, &opts),
            Err(EmmetError::MaxDepthExceeded { max: MAX_AST_DEPTH })
        );

        let big_mult = format!("li*{}", MAX_MULTIPLIER + 1);
        assert_eq!(
            expand_abbreviation(&big_mult, EmmetLanguage::Html, &opts),
            Err(EmmetError::MultiplierTooLarge {
                value: MAX_MULTIPLIER + 1,
                max: MAX_MULTIPLIER
            })
        );

        let fanout_nodes = "ul*20>li*30";
        assert_eq!(
            expand_abbreviation(fanout_nodes, EmmetLanguage::Html, &opts),
            Err(EmmetError::MaxNodesExceeded {
                max: MAX_EXPANDED_NODES
            })
        );

        // Stay well within AST node & expanded node budgets (100 nodes), but exceed 64 KiB output.
        let payload = "x".repeat(400);
        let output_bomb = format!("p{{{payload}}}*100");
        assert!(output_bomb.len() <= MAX_ABBR_BYTES);
        // Each expanded <p>...</p> is ~412 bytes * 100 = ~41 KiB; nest 2 levels of *20 * *10?
        // Actually `div*5>(p{<400>})*40` = 205 nodes <= 512, 5*40*412 = ~82 KiB > 64 KiB!
        let output_bomb_over_64k = format!("div*5>p{{{payload}}}*40");
        assert!(output_bomb_over_64k.len() <= MAX_ABBR_BYTES);
        assert_eq!(
            expand_abbreviation(&output_bomb_over_64k, EmmetLanguage::Html, &opts),
            Err(EmmetError::OutputTooLarge {
                max: MAX_OUTPUT_BYTES
            })
        );
    }
}
