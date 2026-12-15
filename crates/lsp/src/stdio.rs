//! Blocking experimental client for a dedicated worker, never the UI thread.
use crate::{invalid, job, position, receive, send};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, BufReader, ErrorKind},
    os::windows::io::OwnedHandle,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const MAX_TEXT: usize = 512 * 1024;
const MAX_DOCS: usize = 32;
fn timeout() -> io::Error {
    ErrorKind::TimedOut.into()
}
fn uri(path: &Path) -> io::Result<String> {
    Ok(Url::from_file_path(path).map_err(|_| invalid())?.into())
}

fn file_path(raw: &str) -> Option<PathBuf> {
    let url = Url::parse(raw).ok()?;
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    url.to_file_path().ok()
}

#[derive(Clone, Copy)]
pub enum Profile<'a> {
    TypeScript,
    Html,
    Css,
    Angular {
        typescript: &'a Path,
        angular: &'a Path,
    },
}
impl Profile<'_> {
    fn language(self, path: &Path) -> io::Result<&'static str> {
        let ext = path.extension().and_then(|v| v.to_str()).unwrap_or("");
        match (self, ext) {
            (Self::TypeScript | Self::Angular { .. }, "ts") => Ok("typescript"),
            (Self::TypeScript, "js") => Ok("javascript"),
            (Self::Angular { .. } | Self::Html, "html") => Ok("html"),
            (Self::Css, "css") => Ok("css"),
            _ => Err(invalid()),
        }
    }
}

struct Document {
    version: i32,
    text: String,
    diagnostics: Option<Publication>,
}

/// None means the server omitted the version. Such data is provisional,
/// never evidence of a particular revision or authority to apply edits.
#[derive(Debug)]
pub struct Publication {
    pub version: Option<i32>,
    pub items: Vec<Value>,
}
type WriteRequest = (Value, SyncSender<io::Result<()>>);

pub struct Server<'a> {
    child: Child,
    job: Option<OwnedHandle>,
    outgoing: SyncSender<WriteRequest>,
    incoming: Receiver<io::Result<Value>>,
    root: PathBuf,
    profile: Profile<'a>,
    docs: HashMap<String, Document>,
    capabilities: Value,
    requests: crate::Requests,
    incremental: bool,
}

impl<'a> Server<'a> {
    /// Executable, script, probe locations and workspace must be explicitly trusted.
    pub fn start(
        node: &Path,
        script: &Path,
        workspace: &Path,
        profile: Profile<'a>,
    ) -> io::Result<Self> {
        Self::start_interruptible(node, script, workspace, profile, &|| false)
    }

    pub(crate) fn start_interruptible(
        node: &Path,
        script: &Path,
        workspace: &Path,
        profile: Profile<'a>,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Self> {
        if cancelled() {
            return Err(ErrorKind::Interrupted.into());
        }
        if ![node, script, workspace].iter().all(|p| p.is_absolute()) || !workspace.is_dir() {
            return Err(invalid());
        }
        let root = workspace.canonicalize()?;
        let root_uri = uri(&root)?;
        let mut cmd = Command::new(node);
        cmd.current_dir(&root)
            .arg(script)
            .arg("--stdio")
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Profile::Angular {
            typescript,
            angular,
        } = profile
        {
            if ![typescript, angular]
                .iter()
                .all(|p| p.is_absolute() && p.is_dir())
            {
                return Err(invalid());
            }
            cmd.arg("--tsProbeLocations")
                .arg(typescript)
                .arg("--ngProbeLocations")
                .arg(angular);
        }
        let (mut child, job) = job::spawn(&mut cmd)?;
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (tx, incoming) = mpsc::sync_channel(8);
        let (outgoing, rx) = mpsc::sync_channel::<WriteRequest>(1);
        let mut server = Self {
            child,
            job: Some(job),
            outgoing,
            incoming,
            root,
            profile,
            docs: HashMap::new(),
            capabilities: Value::Null,
            requests: Default::default(),
            incremental: false,
        };
        thread::Builder::new().spawn(move || {
            while let Ok((msg, ack)) = rx.recv() {
                let result = send(&mut input, &msg);
                let failed = result.is_err();
                if ack.send(result).is_err() || failed {
                    break;
                }
            }
        })?;
        thread::Builder::new().spawn(move || {
            loop {
                let msg = receive(&mut output);
                let failed = msg.is_err();
                if tx.send(msg).is_err() || failed {
                    break;
                }
            }
        })?;
        let end = Instant::now() + TIMEOUT;
        server.write(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
            "processId":std::process::id(),"rootUri":root_uri,
            "capabilities":{"general":{"positionEncodings":["utf-16"]},"textDocument":{
                "synchronization":{"dynamicRegistration":false},"publishDiagnostics":{"versionSupport":true},
                "completion":{"completionItem":{"snippetSupport":true}},"hover":{},"definition":{}}}
        }}),end)?;
        let result = server.reply_interruptible(0, end, cancelled)?;
        let caps = &result["capabilities"];
        if caps.get("positionEncoding").is_some_and(|v| v != "utf-16") {
            return Err(invalid());
        }
        let sync = &caps["textDocumentSync"];
        if sync.is_object() && sync["openClose"] != true {
            return Err(invalid());
        }
        server.incremental = match sync.as_u64().or_else(|| sync["change"].as_u64()) {
            Some(1) => false,
            Some(2) => true,
            _ => return Err(invalid()),
        };
        server.capabilities = caps.clone();
        server.notify("initialized", json!({}))?;
        Ok(server)
    }
    pub fn capabilities(&self) -> &Value {
        &self.capabilities
    }
    pub fn incremental(&self) -> bool {
        self.incremental
    }

    fn write(&mut self, msg: Value, end: Instant) -> io::Result<()> {
        let (ack, rx) = mpsc::sync_channel(1);
        let result = self
            .outgoing
            .try_send((msg, ack))
            .map_err(|_| io::Error::from(ErrorKind::BrokenPipe))
            .and_then(|_| {
                rx.recv_timeout(end.saturating_duration_since(Instant::now()))
                    .map_err(|_| timeout())?
            });
        if result.is_err() {
            self.job.take();
        }
        result
    }
    fn notify(&mut self, method: &str, params: Value) -> io::Result<()> {
        self.write(
            json!({"jsonrpc":"2.0","method":method,"params":params}),
            Instant::now() + TIMEOUT,
        )
    }
    fn dispatch(
        &mut self,
        end: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Option<Value>> {
        let msg = loop {
            if cancelled() {
                return Err(ErrorKind::Interrupted.into());
            }
            let remaining = end.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(timeout());
            }
            match self
                .incoming
                .recv_timeout(remaining.min(Duration::from_millis(25)))
            {
                Ok(msg) => break msg?,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(ErrorKind::BrokenPipe.into());
                }
            }
        };
        if msg.get("method").is_some() {
            if let Some(request) = msg.get("id") {
                self.write(json!({"jsonrpc":"2.0","id":request,"error":{"code":-32601,"message":"Method not supported"}}),end)?;
            } else if msg["method"] == "textDocument/publishDiagnostics" {
                Self::record_diagnostics(&mut self.docs, msg);
            }
            return Ok(None);
        }
        Ok(Some(msg))
    }

    fn record_diagnostics(docs: &mut HashMap<String, Document>, mut msg: Value) {
        let Some(params) = msg.get_mut("params").and_then(Value::as_object_mut) else {
            return;
        };
        let Some(raw) = params.get("uri").and_then(Value::as_str) else {
            return;
        };
        let Some(path) = file_path(raw) else { return };
        let Some(doc) = docs
            .iter_mut()
            .find_map(|(key, doc)| (file_path(key).as_ref() == Some(&path)).then_some(doc))
        else {
            return;
        };
        let version = match params.get("version") {
            None => None,
            Some(v) if v.as_i64() == Some(i64::from(doc.version)) => Some(doc.version),
            _ => return,
        };
        if let Some(Value::Array(items)) = params.remove("diagnostics")
            && items.len() <= 1000
        {
            doc.diagnostics = Some(Publication { version, items });
        }
    }

    /// Wait on the worker only. Each server owns its stream and its documents.
    pub fn next_diagnostics(
        &mut self,
        key: &str,
        expected: i32,
        end: Instant,
    ) -> io::Result<Publication> {
        self.diagnostics_interruptible(key, expected, end, &|| false)
    }

    pub(crate) fn diagnostics_interruptible(
        &mut self,
        key: &str,
        expected: i32,
        end: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Publication> {
        loop {
            let doc = self
                .docs
                .get_mut(key)
                .filter(|d| d.version == expected)
                .ok_or_else(invalid)?;
            if let Some(batch) = doc.diagnostics.take() {
                return Ok(batch);
            }
            if self.dispatch(end, cancelled)?.is_some() {
                return Err(invalid());
            }
        }
    }

    fn reply(&mut self, id: i32, end: Instant) -> io::Result<Value> {
        self.reply_interruptible(id, end, &|| false)
    }

    fn reply_interruptible(
        &mut self,
        id: i32,
        end: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Value> {
        loop {
            let Some(msg) = self.dispatch(end, cancelled)? else {
                continue;
            };
            if msg["id"] != id || msg.get("error").is_some() {
                return Err(invalid());
            }
            return msg.get("result").cloned().ok_or_else(invalid);
        }
    }

    /// Only existing workspace files. The caller supplies the exact editor snapshot.
    pub fn open(&mut self, relative: &Path, text: &str) -> io::Result<String> {
        if relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
            || text.len() > MAX_TEXT
            || self.docs.len() >= MAX_DOCS
        {
            return Err(invalid());
        }
        let path = self.root.join(relative).canonicalize()?;
        if !path.starts_with(&self.root) || !path.is_file() {
            return Err(invalid());
        }
        let key = uri(&path)?;
        if self.docs.contains_key(&key) {
            return Err(invalid());
        }
        let language = self.profile.language(&path)?;
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument":{"uri":key,"languageId":language,"version":1,"text":text}}),
        )?;
        self.docs.insert(
            key.clone(),
            Document {
                version: 1,
                text: text.into(),
                diagnostics: None,
            },
        );
        Ok(key)
    }
    /// Publish the latest snapshot from the editor after edits have been coalesced.
    /// `expected` is the last acknowledged version of this open document.
    pub fn sync_snapshot(&mut self, key: &str, expected: i32, text: &str) -> io::Result<i32> {
        let doc = self.docs.get(key).ok_or_else(invalid)?;
        if doc.version != expected || text.len() > MAX_TEXT {
            return Err(invalid());
        }
        if doc.text == text {
            return Ok(expected);
        }
        self.change(key, expected, 0..doc.text.len(), text)
    }

    pub fn change(
        &mut self,
        key: &str,
        expected: i32,
        range: std::ops::Range<usize>,
        replacement: &str,
    ) -> io::Result<i32> {
        let doc = self.docs.get(key).ok_or_else(invalid)?;
        if doc.version != expected
            || doc.text.get(range.clone()).is_none()
            || replacement.len() > MAX_TEXT
            || doc.text.len() - range.len() + replacement.len() > MAX_TEXT
        {
            return Err(invalid());
        }
        let point = |byte| -> io::Result<Value> {
            let (line, character) = position(&doc.text, byte).ok_or_else(invalid)?;
            Ok(json!({"line":line,"character":character}))
        };
        let start = point(range.start)?;
        let end = point(range.end)?;
        let version = expected.checked_add(1).ok_or_else(invalid)?;
        let mut text = doc.text.clone();
        text.replace_range(range, replacement);
        let edit = if self.incremental {
            json!({"range":{"start":start,"end":end},"text":replacement})
        } else {
            json!({"text":text})
        };
        self.notify(
            "textDocument/didChange",
            json!({"textDocument":{"uri":key,"version":version},"contentChanges":[edit]}),
        )?;
        // Changing a component can invalidate an external template even
        // though the template's own version has not advanced.
        for other in self.docs.values_mut() {
            other.diagnostics = None;
        }
        self.docs.insert(
            key.into(),
            Document {
                version,
                text,
                diagnostics: None,
            },
        );
        Ok(version)
    }
    /// One synchronous request per worker. On timeout discard this generation.
    pub fn query(
        &mut self,
        key: &str,
        expected: i32,
        feature: crate::Feature,
        byte: usize,
    ) -> io::Result<Value> {
        self.query_interruptible(key, expected, feature, byte, &|| false)
    }

    pub(crate) fn query_interruptible(
        &mut self,
        key: &str,
        expected: i32,
        feature: crate::Feature,
        byte: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Value> {
        if cancelled() {
            return Err(ErrorKind::Interrupted.into());
        }
        let doc = self.docs.get(key).ok_or_else(invalid)?;
        if doc.version != expected {
            return Err(invalid());
        }
        let provider = match feature {
            crate::Feature::Completion => "completionProvider",
            crate::Feature::Hover => "hoverProvider",
            crate::Feature::Definition => "definitionProvider",
        };
        let cap = &self.capabilities[provider];
        if !cap.is_object() && cap != true {
            return Err(ErrorKind::Unsupported.into());
        }
        let msg = self
            .requests
            .request(feature, key, expected, &doc.text, byte)
            .map_err(|_| invalid())?;
        let id = msg["id"].as_i64().ok_or_else(invalid)? as i32;
        let end = Instant::now() + TIMEOUT;
        self.write(msg, end)?;
        let result = self.reply_interruptible(id, end, cancelled);
        if matches!(&result, Err(e) if e.kind() == ErrorKind::Interrupted)
            && let Some(cancel) = self.requests.cancel(id)
        {
            let _ = self.write(cancel, Instant::now() + Duration::from_millis(50));
        }
        self.requests.cancel(id);
        if result.is_err() {
            self.job.take();
        }
        result
    }
    pub(crate) fn running(&self) -> bool {
        self.job.is_some()
    }
    pub fn close(&mut self, key: &str) -> io::Result<()> {
        if !self.docs.contains_key(key) {
            return Err(invalid());
        }
        self.notify("textDocument/didClose", json!({"textDocument":{"uri":key}}))?;
        self.docs.remove(key);
        Ok(())
    }
    pub fn shutdown(mut self) -> io::Result<()> {
        let end = Instant::now() + Duration::from_secs(3);
        self.write(
            json!({"jsonrpc":"2.0","id":-1,"method":"shutdown","params":null}),
            end,
        )?;
        if !self.reply(-1, end)?.is_null() {
            return Err(invalid());
        }
        self.write(json!({"jsonrpc":"2.0","method":"exit"}), end)?;
        while Instant::now() < end {
            if let Some(status) = self.child.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other("server failed"))
                };
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err(timeout())
    }
}
impl Drop for Server<'_> {
    fn drop(&mut self) {
        self.job.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publications_are_scoped_and_unversioned_data_stays_provisional() {
        let key = "file:///C:/demo/app.html";
        let mut docs = HashMap::from([(
            key.to_owned(),
            Document {
                version: 3,
                text: "abc".into(),
                diagnostics: None,
            },
        )]);
        for params in [
            json!({"uri":key,"version":2,"diagnostics":[]}),
            json!({"uri":key,"version":4,"diagnostics":[]}),
            json!({"uri":"file:///C:/other/app.html","version":3,"diagnostics":[]}),
            json!({"uri":key,"version":3,"diagnostics":vec![Value::Null;1001]}),
            json!({"uri":key,"version":3}),
            json!([]),
        ] {
            Server::record_diagnostics(&mut docs, json!({"params":params}));
            assert!(docs[key].diagnostics.is_none());
        }
        Server::record_diagnostics(
            &mut docs,
            json!({"params":{"uri":"file:///c%3A/demo/app.html","diagnostics":[{"message":"check"}]}}),
        );
        let batch = docs[key].diagnostics.as_ref().unwrap();
        assert_eq!(batch.version, None);
        assert_eq!(batch.items.len(), 1);
        Server::record_diagnostics(
            &mut docs,
            json!({"params":{"uri":key,"version":3,"diagnostics":[]}}),
        );
        let clear = docs[key].diagnostics.as_ref().unwrap();
        assert_eq!(clear.version, Some(3));
        assert!(clear.items.is_empty());
    }
}
