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
const MAX_TEXT: usize = 512 * 1024;
const MAX_DOCS: usize = 32;
fn timeout() -> io::Error {
    ErrorKind::TimedOut.into()
}
fn uri(path: &Path) -> io::Result<String> {
    Ok(Url::from_file_path(path).map_err(|_| invalid())?.into())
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
        let result = server.reply(0, end)?;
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
    fn reply(&mut self, id: i32, end: Instant) -> io::Result<Value> {
        loop {
            if Instant::now() >= end {
                return Err(timeout());
            }
            let msg = self
                .incoming
                .recv_timeout(end.saturating_duration_since(Instant::now()))
                .map_err(|e| match e {
                    mpsc::RecvTimeoutError::Timeout => timeout(),
                    _ => ErrorKind::BrokenPipe.into(),
                })??;
            if msg.get("method").is_some() {
                if let Some(request) = msg.get("id") {
                    self.write(json!({"jsonrpc":"2.0","id":request,"error":{"code":-32601,"message":"Method not supported"}}),end)?;
                }
                continue;
            }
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
            },
        );
        Ok(key)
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
        self.docs.insert(key.into(), Document { version, text });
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
        let result = self.reply(id, end);
        self.requests.cancel(id);
        if result.is_err() {
            self.job.take();
        }
        result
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
