//! Transport primitives for one server generation. Explicit Windows stdio experiments.
#[cfg(windows)]
pub mod editor;
#[cfg(windows)]
mod job;
#[cfg(windows)]
pub mod stdio;
#[cfg(windows)]
pub mod worker;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, BufRead, ErrorKind, Read, Write},
};

const BODY: usize = 4 * 1024 * 1024;
const HEADER: u64 = 8192;
const MAX_PENDING: usize = 64;

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

/// On malformed input the caller must discard the stream.
pub fn receive(reader: &mut impl BufRead) -> io::Result<Value> {
    let mut header = reader.by_ref().take(HEADER);
    let mut length = None;
    loop {
        let mut line = String::new();
        header.read_line(&mut line)?;
        let line = line.strip_suffix("\r\n").ok_or_else(invalid)?;
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or_else(invalid)?;
        if name.eq_ignore_ascii_case("Content-Length") {
            let size = value.trim().parse::<usize>().map_err(|_| invalid())?;
            if size > BODY || length.replace(size).is_some() {
                return Err(invalid());
            }
        }
    }
    let mut bytes = vec![0; length.ok_or_else(invalid)?];
    reader.read_exact(&mut bytes)?;
    let message: Value = serde_json::from_slice(&bytes)?;
    if message["jsonrpc"] != "2.0" {
        return Err(invalid());
    }
    Ok(message)
}

pub fn send(writer: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    if body.len() > BODY {
        return Err(invalid());
    }
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}

pub fn position(text: &str, byte: usize) -> Option<(u32, u32)> {
    let prefix = text.get(..byte)?;
    if prefix.ends_with('\r') && text[byte..].starts_with('\n') {
        return None;
    }
    Some((
        prefix
            .bytes()
            .filter(|&b| b == b'\n')
            .count()
            .try_into()
            .ok()?,
        prefix
            .rsplit('\n')
            .next()?
            .encode_utf16()
            .count()
            .try_into()
            .ok()?,
    ))
}

pub fn offset(text: &str, line: u32, character: u32) -> Option<usize> {
    let mut start = 0;
    for _ in 0..line {
        start += text[start..].find('\n')? + 1;
    }
    let row = text[start..].split('\n').next()?;
    let row = row.strip_suffix('\r').unwrap_or(row);
    let mut units = 0;
    for (i, c) in row.char_indices() {
        if units == character as usize {
            return Some(start + i);
        }
        units += c.len_utf16();
    }
    (units == character as usize).then_some(start + row.len())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    Completion,
    Hover,
    Definition,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejected {
    Busy,
    InvalidPosition,
    Exhausted,
}

#[derive(Default)]
pub struct Requests {
    next: i32,
    pending: HashMap<i32, (String, i32, Feature)>,
}

impl Requests {
    /// Use the exact canonical document snapshot sent to this UTF-16 server.
    pub fn request(
        &mut self,
        feature: Feature,
        uri: &str,
        version: i32,
        text: &str,
        byte: usize,
    ) -> Result<Value, Rejected> {
        if self.pending.len() >= MAX_PENDING {
            return Err(Rejected::Busy);
        }
        let (line, character) = position(text, byte).ok_or(Rejected::InvalidPosition)?;
        let method = match feature {
            Feature::Completion => "textDocument/completion",
            Feature::Hover => "textDocument/hover",
            Feature::Definition => "textDocument/definition",
        };
        self.next = self.next.checked_add(1).ok_or(Rejected::Exhausted)?;
        self.pending
            .insert(self.next, (uri.into(), version, feature));
        Ok(
            json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":{"textDocument":{"uri":uri},"position":{"line":line,"character":character}}}),
        )
    }
    pub fn cancel(&mut self, id: i32) -> Option<Value> {
        self.pending.remove(&id)?;
        Some(json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":id}}))
    }
    /// Only feed responses from this instance's stream. Never open returned URIs here.
    pub fn accept(
        &mut self,
        response: &Value,
        current: impl FnOnce(&str) -> Option<i32>,
    ) -> Option<Feature> {
        if response["jsonrpc"] != "2.0"
            || response.get("method").is_some()
            || (response.get("result").is_some() == response.get("error").is_some())
        {
            return None;
        }
        let id = i32::try_from(response["id"].as_i64()?).ok()?;
        let (uri, version, feature) = self.pending.remove(&id)?;
        (current(&uri) == Some(version)).then_some(feature)
    }
}

pub fn diagnostics<'a>(message: &'a Value, uri: &str, version: i32) -> Option<&'a [Value]> {
    let p = &message["params"];
    if message["jsonrpc"] != "2.0"
        || message["method"] != "textDocument/publishDiagnostics"
        || p["uri"] != uri
        || p["version"] != version
    {
        return None;
    }
    let list = p["diagnostics"].as_array()?;
    (list.len() <= 1000).then_some(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_roundtrip() {
        let s = "á🙂\r\n中\n";
        for i in [0, 2, 6, 8, 11, 12] {
            let (l, c) = position(s, i).unwrap();
            assert_eq!(offset(s, l, c), Some(i));
        }
        assert_eq!(position(s, 7), None);
        assert_eq!(position(s, 3), None);
        assert_eq!(offset(s, 0, 2), None);
        assert_eq!(offset(s, 1, 2), None);
    }
    #[test]
    fn bounded_headers_and_body() {
        for h in [
            "Content-Length: 99999999\r\n\r\n",
            "Content-Length: 1\r\nContent-Length: 1\r\n\r\n0",
            "Content-Length: 3\r\n\r\n{}",
            &"x".repeat(8193),
        ] {
            assert!(receive(&mut h.as_bytes()).is_err());
        }
    }
    #[test]
    fn simulated_template_server() {
        let mut client = Requests::default();
        let uri = "file:///demo/app.html";
        let mut wire = vec![];
        for f in [Feature::Hover, Feature::Completion, Feature::Definition] {
            send(
                &mut wire,
                &client.request(f, uri, 5, "🙂{{title}}", 6).unwrap(),
            )
            .unwrap();
        }
        let mut stream = wire.as_slice();
        let mut replies = vec![];
        for id in 1..=3 {
            let req = receive(&mut stream).unwrap();
            assert_eq!(req["params"]["position"]["character"], 4);
            assert_eq!(req["id"], id);
            let result = match req["method"].as_str().unwrap() {
                "textDocument/hover" => json!({"contents":"título"}),
                "textDocument/completion" => json!([{"label":"title"}]),
                "textDocument/definition" => {
                    json!({"uri":"file:///demo/app.ts","range":{"start":{"line":2,"character":0},"end":{"line":2,"character":5}}})
                }
                _ => panic!(),
            };
            send(
                &mut replies,
                &json!({"jsonrpc":"2.0","id":id,"result":result}),
            )
            .unwrap();
        }
        let mut stream = replies.as_slice();
        assert_eq!(client.cancel(1).unwrap()["params"]["id"], 1);
        assert_eq!(
            client.accept(&receive(&mut stream).unwrap(), |_| Some(5)),
            None
        );
        assert_eq!(
            client.accept(&receive(&mut stream).unwrap(), |_| Some(6)),
            None
        );
        let definition = receive(&mut stream).unwrap();
        assert_eq!(
            client.accept(&definition, |u| (u == uri).then_some(5)),
            Some(Feature::Definition)
        );
        assert_eq!(definition["result"]["uri"], "file:///demo/app.ts");
        let msg = json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"version":5,"diagnostics":[]}});
        assert!(diagnostics(&msg, uri, 5).unwrap().is_empty());
        assert!(diagnostics(&msg, uri, 6).is_none());
    }
    #[test]
    fn cancellation_when_full() {
        let mut client = Requests::default();
        for _ in 0..MAX_PENDING {
            client.request(Feature::Hover, "u", 1, "", 0).unwrap();
        }
        assert_eq!(
            client.request(Feature::Hover, "u", 1, "", 0),
            Err(Rejected::Busy)
        );
        client.cancel(3).unwrap();
        client.request(Feature::Hover, "u", 1, "", 0).unwrap();
    }
}
