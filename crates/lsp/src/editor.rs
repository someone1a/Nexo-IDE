//! Experimental Windows adapter. Parse on the LSP worker, never on the UI thread.
//! No server-supplied URI is opened and no command or edit is executed here.
use crate::{
    Feature,
    stdio::{Publication, Server},
};
use serde_json::Value;
use std::{io, ops::Range, path::PathBuf};
use url::Url;

const MAX_RESULTS: usize = 256;
const MAX_TEXT: usize = 16 * 1024;

/// Generation changes on workspace switch or server restart. Never reuse a
/// document ID after closing and reopening it within a generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub generation: u64,
    pub document: u64,
    pub revision: u64,
    pub lsp: i32,
}

/// Snapshot exactly as sent to didOpen/didChange. Cache line starts once so
/// many ranges near the end of a file do not each scan all prior lines.
pub struct Snapshot<'a> {
    version: Version,
    uri: &'a str,
    path: PathBuf,
    text: &'a str,
    lines: Vec<usize>,
    // (line, UTF-16 column, byte) every 128 scalars on long lines.
    checkpoints: Vec<(usize, usize, usize)>,
}
fn path(uri: &str) -> Option<PathBuf> {
    let url = Url::parse(uri).ok()?;
    if url.scheme() != "file"
        || url.host_str().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    url.to_file_path().ok()
}
fn number(v: &Value) -> Option<usize> {
    usize::try_from(v.as_u64()?).ok()
}
fn limited(s: &str) -> Option<&str> {
    (!s.is_empty() && s.len() <= MAX_TEXT).then_some(s)
}

impl<'a> Snapshot<'a> {
    /// URI must be the one returned by Server::open, not an arbitrary LSP destination.
    pub fn new(version: Version, uri: &'a str, text: &'a str) -> Option<Self> {
        if text.len() > 512 * 1024 {
            return None;
        }
        let mut lines = vec![0];
        let mut checkpoints = Vec::new();
        let (mut units, mut count) = (0, 0);
        for (i, ch) in text.char_indices() {
            if ch == '\n' {
                lines.push(i + 1);
                (units, count) = (0, 0);
                continue;
            }
            units += ch.len_utf16();
            count += 1;
            if count == 128 && ch != '\r' {
                checkpoints.push((lines.len() - 1, units, i + ch.len_utf8()));
                count = 0;
            }
        }
        Some(Self {
            version,
            uri,
            path: path(uri)?,
            text,
            lines,
            checkpoints,
        })
    }
    fn byte(&self, point: &Value) -> Option<usize> {
        let line = number(&point["line"])?;
        let start = *self.lines.get(line)?;
        let end = self.lines.get(line + 1).map_or(self.text.len(), |n| n - 1);
        let row = &self.text[start..end];
        let row = row.strip_suffix('\r').unwrap_or(row);
        let col = number(&point["character"])?;
        if col > row.len() {
            return None;
        }
        let n = self
            .checkpoints
            .partition_point(|&(l, u, _)| (l, u) <= (line, col));
        let (mut units, base) = match self.checkpoints[..n].last() {
            Some(&(l, u, b)) if l == line => (u, b),
            _ => (0, start),
        };
        for (index, ch) in row[base - start..].char_indices() {
            if units == col {
                return Some(base + index);
            }
            units += ch.len_utf16();
            if units > col {
                return None;
            }
        }
        (units == col).then_some(start + row.len())
    }
    fn range(&self, value: &Value) -> Option<Range<usize>> {
        let a = self.byte(&value["start"])?;
        let b = self.byte(&value["end"])?;
        (a <= b).then_some(a..b)
    }
    /// Prefix is computed by the editor, not guessed from the server label.
    pub fn request(&self, serial: u64, feature: Feature, prefix: Range<usize>) -> Option<Request> {
        self.text.get(prefix.clone())?;
        let start = crate::position(self.text, prefix.start)?;
        let end = crate::position(self.text, prefix.end)?;
        (start.0 == end.0).then_some(Request {
            version: self.version,
            serial,
            feature,
            prefix,
        })
    }
    pub fn next_diagnostics(
        &self,
        server: &mut Server<'_>,
        deadline: std::time::Instant,
    ) -> io::Result<Diagnostics> {
        let publication = server.next_diagnostics(self.uri, self.version.lsp, deadline)?;
        self.diagnostics(publication).ok_or_else(crate::invalid)
    }
    pub(crate) fn diagnostics(&self, publication: Publication) -> Option<Diagnostics> {
        if publication.version.is_some_and(|v| v != self.version.lsp)
            || publication.items.len() > 1000
        {
            return None;
        }
        let mut entries = Vec::new();
        for item in publication.items {
            let Some(range) = self.range(&item["range"]) else {
                continue;
            };
            let Some(message) = item["message"].as_str().and_then(limited) else {
                continue;
            };
            let severity = match item["severity"].as_u64() {
                Some(1) => Severity::Error,
                Some(2) => Severity::Warning,
                Some(4) => Severity::Hint,
                _ => Severity::Info,
            };
            entries.push(Diagnostic {
                range,
                message: message.into(),
                severity,
            });
        }
        Some(Diagnostics {
            observed: self.version,
            provisional: publication.version.is_none(),
            entries,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    version: Version,
    serial: u64,
    feature: Feature,
    prefix: Range<usize>,
}
pub struct Response {
    request: Request,
    results: Results,
}
impl Response {
    /// The current ticket changes on caret moves, cancellation and edits.
    pub fn take(self, current: Option<&Request>) -> Option<Results> {
        (Some(&self.request) == current).then_some(self.results)
    }
}
#[derive(Debug)]
pub enum Results {
    Completion {
        items: Vec<Suggestion>,
        incomplete: bool,
    },
    Hover(Option<Hover>),
    Definitions(Vec<Location>),
}
#[derive(Debug)]
pub struct Suggestion {
    pub label: String,
    pub edit: Option<Replacement>,
}
#[derive(Debug)]
pub struct Replacement {
    pub range: Range<usize>,
    pub text: String,
}
#[derive(Debug)]
pub struct Hover {
    pub text: String,
    pub range: Option<Range<usize>>,
}
#[derive(Debug)]
pub struct Location {
    pub target: Version,
    pub range: Range<usize>,
}
#[derive(Debug)]
pub struct Diagnostics {
    pub observed: Version,
    pub provisional: bool,
    pub entries: Vec<Diagnostic>,
}
#[derive(Debug)]
pub struct Diagnostic {
    pub range: Range<usize>,
    pub message: String,
    pub severity: Severity,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

impl Request {
    /// One call on the existing blocking worker. The caller retains the ticket
    /// and checks it on receipt. Revalidate each destination before navigation.
    pub fn query(
        &self,
        server: &mut Server<'_>,
        source: &Snapshot<'_>,
        open: &[&Snapshot<'_>],
    ) -> io::Result<Response> {
        self.query_interruptible(server, source, open, &|| false)
    }

    pub(crate) fn query_interruptible(
        &self,
        server: &mut Server<'_>,
        source: &Snapshot<'_>,
        open: &[&Snapshot<'_>],
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Response> {
        if self.version != source.version {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let value = server.query_interruptible(
            source.uri,
            self.version.lsp,
            self.feature,
            self.prefix.end,
            cancelled,
        )?;
        Ok(self.decode(source, open, &value))
    }
    fn decode(&self, source: &Snapshot<'_>, open: &[&Snapshot<'_>], value: &Value) -> Response {
        let results = match self.feature {
            Feature::Completion => {
                let raw = value
                    .as_array()
                    .or_else(|| value["items"].as_array())
                    .map_or(&[][..], Vec::as_slice);
                let items = raw
                    .iter()
                    .take(MAX_RESULTS)
                    .filter_map(|item| {
                        let label = limited(item["label"].as_str()?)?;
                        let edit = self.replacement(source, item, label, &value["itemDefaults"]);
                        Some(Suggestion {
                            label: label.into(),
                            edit,
                        })
                    })
                    .collect();
                Results::Completion {
                    items,
                    incomplete: raw.len() > MAX_RESULTS || value["isIncomplete"] == true,
                }
            }
            Feature::Hover => Results::Hover(hover(source, value)),
            Feature::Definition => {
                let raw = value
                    .as_array()
                    .map_or(std::slice::from_ref(value), Vec::as_slice);
                let locations =
                    raw.iter()
                        .take(MAX_RESULTS)
                        .filter_map(|item| {
                            let (uri, range) = if item.get("targetUri").is_some() {
                                (&item["targetUri"], &item["targetSelectionRange"])
                            } else {
                                (&item["uri"], &item["range"])
                            };
                            let destination = path(uri.as_str()?)?;
                            let doc = std::iter::once(source).chain(open.iter().copied()).find(
                                |doc| {
                                    doc.version.generation == self.version.generation
                                        && doc.path == destination
                                },
                            )?;
                            Some(Location {
                                target: doc.version,
                                range: doc.range(range)?,
                            })
                        })
                        .collect();
                Results::Definitions(locations)
            }
        };
        Response {
            request: self.clone(),
            results,
        }
    }

    fn replacement(
        &self,
        source: &Snapshot<'_>,
        item: &Value,
        label: &str,
        defaults: &Value,
    ) -> Option<Replacement> {
        // Show complex items, but never silently flatten snippets, imports,
        // insert/replace pairs or command-bearing completions to plain edits.
        if !defaults.is_null()
            || !item["command"].is_null()
            || item
                .get("additionalTextEdits")
                .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
            || item.get("insertTextFormat").is_some_and(|v| v != 1)
        {
            return None;
        }
        let (range, text) = if let Some(edit) = item.get("textEdit") {
            let range = source.range(&edit["range"])?;
            if range.start > self.prefix.end
                || range.end < self.prefix.end
                || edit["range"]["start"]["line"] != edit["range"]["end"]["line"]
            {
                return None;
            }
            (range, edit["newText"].as_str()?)
        } else {
            (
                self.prefix.clone(),
                match item.get("insertText") {
                    Some(v) => v.as_str()?,
                    None => label,
                },
            )
        };
        Some(Replacement {
            range,
            text: limited(text)?.into(),
        })
    }
}
fn hover(source: &Snapshot<'_>, value: &Value) -> Option<Hover> {
    let range = match value.get("range") {
        Some(r) => Some(source.range(r)?),
        None => None,
    };
    let contents = &value["contents"];
    let parts = contents
        .as_array()
        .map_or(std::slice::from_ref(contents), Vec::as_slice);
    let mut text = String::new();
    for part in parts.iter().take(32) {
        let Some(s) = part
            .as_str()
            .or_else(|| part["value"].as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if text.len() + s.len() + 1 > MAX_TEXT {
            break;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(s);
    }
    (!text.is_empty()).then_some(Hover { text, range })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const V: Version = Version {
        generation: 4,
        document: 2,
        revision: 7,
        lsp: 3,
    };
    const URI: &str = "file:///C:/demo/app.ts";
    fn span(a: u32, b: u32) -> Value {
        json!({"start":{"line":0,"character":a},"end":{"line":0,"character":b}})
    }
    #[test]
    fn diagnostics_are_byte_ranges_and_surrogate_halves_are_rejected() {
        let text = format!("{}🙂é\r\nβ", "x".repeat(128));
        let doc = Snapshot::new(V, URI, &text).unwrap();
        let batch = doc
            .diagnostics(Publication {
                version: None,
                items: vec![
                    json!({"range":span(128,131),"severity":1,"message":"error"}),
                    json!({"range":span(129,131),"message":"bad"}),
                    json!({"range":span(130,128),"message":"backwards"}),
                ],
            })
            .unwrap();
        assert!(batch.provisional);
        assert_eq!(batch.entries.len(), 1);
        assert_eq!(&text[batch.entries[0].range.clone()], "🙂é");
        assert_eq!(doc.byte(&json!({"line":1,"character":1})), Some(text.len()));
        assert!(
            doc.diagnostics(Publication {
                version: Some(2),
                items: vec![]
            })
            .is_none()
        );
        assert!(
            !doc.diagnostics(Publication {
                version: Some(3),
                items: vec![]
            })
            .unwrap()
            .provisional
        );
    }
    #[test]
    fn plain_completion_replaces_prefix_only_and_never_executes_commands() {
        let doc = Snapshot::new(V, URI, "🙂ti").unwrap();
        let r = doc.request(1, Feature::Completion, 4..6).unwrap();
        let value = json!({"items":[{"label":"title"},{"label":"rename","command":{"command":"ignored"}},
            {"label":"import","additionalTextEdits":[{}]},{"label":"snippet","insertTextFormat":2},
            {"label":"bad","textEdit":{"range":span(0,1),"newText":"x"}}]});
        let Results::Completion { items, .. } = r.decode(&doc, &[], &value).take(Some(&r)).unwrap()
        else {
            panic!()
        };
        assert_eq!(items.len(), 5);
        let edit = items[0].edit.as_ref().unwrap();
        assert_eq!(edit.range, 4..6);
        assert_eq!(edit.text, "title");
        assert!(items[1..].iter().all(|i| i.edit.is_none()));
    }
    #[test]
    fn navigation_never_opens_a_server_path() {
        let src = Snapshot::new(V, URI, "x").unwrap();
        let dest =
            Snapshot::new(Version { document: 3, ..V }, "file:///C:/demo/a.html", "🙂").unwrap();
        let old = Snapshot::new(Version { generation: 3, ..V }, "file:///C:/old.ts", "xx").unwrap();
        let r = src.request(1, Feature::Definition, 0..0).unwrap();
        let value = json!([{"targetUri":"file:///c%3A/demo/a.html","targetSelectionRange":span(0,2)},
            {"uri":"file:///C:/old.ts","range":span(0,1)},{"uri":"https://example.org","range":span(0,1)},
            {"uri":"file:///C:/outside.ts","range":span(0,1)}]);
        let Results::Definitions(list) = r
            .decode(&src, &[&dest, &old], &value)
            .take(Some(&r))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].target, dest.version);
        assert_eq!(list[0].range, 0..4);
    }
    #[test]
    fn moved_caret_cancel_and_new_revision_discard_hover() {
        let doc = Snapshot::new(V, URI, "title").unwrap();
        let r = doc.request(3, Feature::Hover, 1..1).unwrap();
        let receive = || {
            r.decode(
                &doc,
                &[],
                &json!({"contents":{"kind":"markdown","value":"title"},"range":span(0,5)}),
            )
        };
        assert!(receive().take(None).is_none());
        for other in [
            Request {
                serial: 4,
                ..r.clone()
            },
            Request {
                prefix: 2..2,
                ..r.clone()
            },
            Request {
                version: Version { revision: 8, ..V },
                ..r.clone()
            },
        ] {
            assert!(receive().take(Some(&other)).is_none());
        }
        let Results::Hover(Some(h)) = receive().take(Some(&r)).unwrap() else {
            panic!()
        };
        assert_eq!(h.text, "title");
        assert_eq!(h.range, Some(0..5));
    }
}
