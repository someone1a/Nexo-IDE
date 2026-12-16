//! Explicit, local-only static preview. Never runs project commands.
use super::{
    FILE_READ_ATTRIBUTES, FILE_STANDARD_INFO, FileStandardInfo, WorkspaceFiles, open_entry,
    options, pin_directory, query, split_entry, validate_name,
};
use percent_encoding::percent_decode_str;
use std::{
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::RecvTimeoutError,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::FILE_READ_DATA;

const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_HEADER: usize = 8192;
const WORKERS: usize = 4;
const IO_WAIT: Duration = Duration::from_millis(200);
const HTML: &str = "text/html; charset=utf-8";
const RELOAD_SCRIPT: &[u8] = br#"(() => {
    const script = document.currentScript;
    const endpoint = new URL(".nexo-reload", script.src);
    let generation = script.dataset.generation;
    async function poll() {
        try {
            const response = await fetch(endpoint, { cache: "no-store" });
            if (response.ok) {
                const next = await response.text();
                if (next !== "0") {
                    if (generation !== "0" && generation !== next) {
                        location.reload();
                        return;
                    }
                    generation = next;
                }
            }
        } catch (_) {
            // The preview may be restarting or closed.
        }
        setTimeout(poll, 600);
    }
    setTimeout(poll, 600);
})();"#;

pub struct LiveServer {
    address: SocketAddr,
    url: String,
    stopped: Arc<AtomicBool>,
    workers: Vec<JoinHandle<io::Result<()>>>,
}

impl WorkspaceFiles {
    /// Bind only on explicit user action. Port zero selects a free port.
    pub fn start_preview(self: &Arc<Self>, port: u16) -> io::Result<LiveServer> {
        let socket = Arc::new(TcpListener::bind((Ipv4Addr::LOCALHOST, port))?);
        socket.set_nonblocking(true)?;
        let address = socket.local_addr()?;
        let host = address.to_string();
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(|_| io::Error::other("preview secret unavailable"))?;
        let prefix = format!("/{:032x}/", u128::from_le_bytes(nonce));
        let mut server = LiveServer {
            address,
            url: format!("http://{host}{prefix}"),
            stopped: Arc::new(AtomicBool::new(false)),
            workers: vec![],
        };
        let watcher = self.watch_files(Duration::from_millis(500))?;
        let generation = Arc::new(AtomicU64::new(0));
        let changes = generation.clone();
        let stop = server.stopped.clone();
        server.workers.push(
            thread::Builder::new()
                .name("nexo-preview-reload".into())
                .spawn(move || {
                    let mut last = None;
                    while !stop.load(Ordering::Acquire) {
                        match watcher.updates().recv_timeout(IO_WAIT) {
                            Ok(Ok(next)) if last.as_ref() != Some(&next) => {
                                last = Some(next);
                                changes.fetch_add(1, Ordering::Release);
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                            _ => {}
                        }
                    }
                    Ok(())
                })?,
        );
        for _ in 0..WORKERS {
            let listener = socket.clone();
            let workspace = self.clone();
            let stop = server.stopped.clone();
            let host = host.clone();
            let prefix = prefix.clone();
            let generation = generation.clone();
            server
                .workers
                .push(
                    thread::Builder::new()
                        .name("nexo-preview".into())
                        .spawn(move || {
                            while !stop.load(Ordering::Acquire) {
                                match listener.accept() {
                                    Ok((stream, peer)) if peer.ip().is_loopback() => {
                                        let _ = serve(
                                            stream,
                                            &workspace,
                                            &host,
                                            &prefix,
                                            &stop,
                                            &generation,
                                        );
                                    }
                                    Ok(_) => {}
                                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                                        thread::park_timeout(Duration::from_millis(20))
                                    }
                                    Err(e)
                                        if matches!(
                                            e.kind(),
                                            ErrorKind::Interrupted | ErrorKind::ConnectionAborted
                                        ) =>
                                    {
                                        continue;
                                    }
                                    Err(e) => {
                                        stop.store(true, Ordering::Release);
                                        return Err(e);
                                    }
                                }
                            }
                            Ok(())
                        })?,
                );
        }
        Ok(server)
    }
}

impl LiveServer {
    /// Treat as a session capability. Do not log or persist.
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn port(&self) -> u16 {
        self.address.port()
    }
    pub fn running(&self) -> bool {
        !self.stopped.load(Ordering::Acquire) && self.workers.iter().all(|t| !t.is_finished())
    }
    pub fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        for worker in &self.workers {
            worker.thread().unpark();
        }
    }
    /// Wait for port release off the UI thread.
    pub fn stop(mut self) -> io::Result<()> {
        self.cancel();
        let mut result = Ok(());
        for worker in self.workers.drain(..) {
            if let Err(e) = worker
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("preview worker failed")))
            {
                result = Err(e);
            }
        }
        result
    }
}
impl Drop for LiveServer {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn resource(target: &str, prefix: &str) -> Option<(PathBuf, &'static str)> {
    let raw = target.split('?').next()?.strip_prefix(prefix)?;
    let mut path = PathBuf::new();
    let mut parts = raw.split('/').peekable();
    for depth in 0.. {
        let Some(part) = parts.next() else { break };
        if depth >= 64 {
            return None;
        }
        if part.is_empty() && parts.peek().is_none() {
            path.push("index.html");
            break;
        }
        let name = percent_decode_str(part).decode_utf8().ok()?;
        // Reject separators, streams, DOS aliases, double escapes and private trees.
        if name.starts_with('.')
            || name.contains('%')
            || ["node_modules", "target"]
                .iter()
                .any(|n| name.eq_ignore_ascii_case(n))
        {
            return None;
        }
        validate_name(name.as_ref().as_ref()).ok()?;
        path.push(name.as_ref());
    }
    let mime = match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "html" | "htm" => HTML,
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        _ => return None,
    };
    Some((path, mime))
}

fn read_asset(
    workspace: &WorkspaceFiles,
    path: &Path,
    head: bool,
    stop: &AtomicBool,
) -> Option<(u64, Vec<u8>)> {
    let (parent, name) = split_entry(path).ok()?;
    let anchors = pin_directory(&workspace.root, parent).ok()?;
    let file = open_entry(
        anchors.last()?,
        name,
        &options(FILE_READ_ATTRIBUTES | FILE_READ_DATA),
    )
    .ok()?;
    let info: FILE_STANDARD_INFO = query(&file, FileStandardInfo).ok()?;
    if info.Directory || info.DeletePending || info.NumberOfLinks != 1 {
        return None;
    }
    let size = u64::try_from(info.EndOfFile).ok()?;
    if size > MAX_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    if !head {
        let mut input = file.take(size + 1);
        let mut chunk = [0; 32768];
        while !stop.load(Ordering::Acquire) {
            let n = input.read(&mut chunk).ok()?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..n]);
        }
        if bytes.len() as u64 != size {
            return None;
        }
    }
    Some((size, bytes))
}

fn serve(
    mut stream: TcpStream,
    workspace: &WorkspaceFiles,
    host: &str,
    prefix: &str,
    stop: &AtomicBool,
    generation: &AtomicU64,
) -> io::Result<()> {
    stream.set_read_timeout(Some(IO_WAIT))?;
    stream.set_write_timeout(Some(IO_WAIT))?;
    let end = Instant::now() + Duration::from_secs(3);
    let mut buf = [0; MAX_HEADER];
    let mut used = 0;
    loop {
        if stop.load(Ordering::Acquire) || Instant::now() >= end {
            return Ok(());
        }
        if used == buf.len() {
            return error(&mut stream, "431 Request Header Fields Too Large");
        }
        match stream.read(&mut buf[used..]) {
            Ok(0) => return Ok(()),
            Ok(n) => used += n,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
        if buf[..used].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut req = httparse::Request::new(&mut headers);
    if !matches!(req.parse(&buf[..used]),Ok(httparse::Status::Complete(n)) if n==used)
        || req.version != Some(1)
    {
        return error(&mut stream, "400 Bad Request");
    }
    let mut hosts = req
        .headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("host"));
    if hosts.next().map(|h| h.value) != Some(host.as_bytes())
        || hosts.next().is_some()
        || req.headers.iter().any(|h| {
            h.name.eq_ignore_ascii_case("transfer-encoding")
                || (h.name.eq_ignore_ascii_case("content-length") && h.value != b"0")
        })
    {
        return error(&mut stream, "400 Bad Request");
    }
    let head = match req.method {
        Some("HEAD") => true,
        Some("GET") => false,
        _ => return error(&mut stream, "405 Method Not Allowed"),
    };
    let target = req.path.unwrap_or_default();
    let revision = generation.load(Ordering::Acquire);
    let route = target
        .split('?')
        .next()
        .and_then(|path| path.strip_prefix(prefix));
    let (mime, size, body) = match route {
        Some(".nexo-reload") => {
            let body = revision.to_string().into_bytes();
            ("text/plain; charset=utf-8", body.len() as u64, body)
        }
        Some(".nexo-reload.js") => (
            "text/javascript; charset=utf-8",
            RELOAD_SCRIPT.len() as u64,
            RELOAD_SCRIPT.to_vec(),
        ),
        _ => {
            let Some((path, mime)) = resource(target, prefix) else {
                return error(&mut stream, "404 Not Found");
            };
            let Some((mut size, mut body)) =
                read_asset(workspace, &path, head && mime != HTML, stop)
            else {
                return error(&mut stream, "404 Not Found");
            };
            if mime == HTML && std::str::from_utf8(&body).is_ok() {
                write!(
                    body,
                    "\n<script defer src=\"{prefix}.nexo-reload.js\" data-generation=\"{revision}\"></script>"
                )?;
                size = body.len() as u64;
            }
            (mime, size, body)
        }
    };
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: {mime}\r\nContent-Length: {size}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\nContent-Security-Policy: frame-ancestors 'none'; base-uri 'self'; worker-src 'none'\r\n\r\n"
    )?;
    if head {
        return Ok(());
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut rest = &body[..];
    while !rest.is_empty() && !stop.load(Ordering::Acquire) && Instant::now() < deadline {
        let n = stream.write(rest)?;
        if n == 0 {
            break;
        }
        rest = &rest[n..];
    }
    Ok(())
}
fn error(stream: &mut TcpStream, status: &str) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\nAllow: GET, HEAD\r\nContent-Length: 0\r\nCache-Control: no-store\r\n\r\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn setup() -> (tempfile::TempDir, Arc<WorkspaceFiles>, LiveServer) {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("index.html"), "hola").unwrap();
        let workspace = Arc::new(WorkspaceFiles::open(root.path()).unwrap());
        let server = workspace.start_preview(0).unwrap();
        (root, workspace, server)
    }
    fn request(server: &LiveServer, method: &str, path: &str, host: &str) -> Vec<u8> {
        let mut stream = TcpStream::connect(server.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(stream, "{method} {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut bytes = vec![];
        stream.read_to_end(&mut bytes).unwrap();
        bytes
    }
    fn prefix(s: &LiveServer) -> &str {
        s.url()
            .strip_prefix(&format!("http://{}", s.address))
            .unwrap()
    }
    fn fetch(s: &LiveServer, path: &str) -> Vec<u8> {
        request(
            s,
            "GET",
            &format!("{}{path}", prefix(s)),
            &s.address.to_string(),
        )
    }
    #[test]
    fn serves_fresh_html_and_binary_and_head() {
        let (root, _w, s) = setup();
        assert!(s.running() && s.address.ip().is_loopback());
        let bytes = fetch(&s, "");
        assert!(bytes.starts_with(b"HTTP/1.1 200"));
        assert!(bytes.windows(9).any(|part| part == b"\r\n\r\nhola\n"));
        fs::write(root.path().join("index.html"), "nuevo").unwrap();
        let get = fetch(&s, "index.html?a=1");
        let get = String::from_utf8(get).unwrap();
        let (_, body) = get.split_once("\r\n\r\n").unwrap();
        assert!(body.starts_with("nuevo\n"));
        let head = request(&s, "HEAD", prefix(&s), &s.address.to_string());
        let text = String::from_utf8(head).unwrap();
        assert!(text.contains(&format!("Content-Length: {}\r\n", body.len())));
        assert!(text.ends_with("\r\n\r\n"));
        fs::create_dir(root.path().join("img")).unwrap();
        fs::write(root.path().join("img/í cono.png"), [0, 255, 1]).unwrap();
        assert!(fetch(&s, "img/%C3%AD%20cono.png").ends_with(&[0, 255, 1]));
        s.stop().unwrap();
    }
    #[test]
    fn reload_tracks_real_changes_with_session_scope() {
        let (root, _workspace, server) = setup();
        let css = root.path().join("site.css");
        fs::write(&css, "body {}").unwrap();
        // Restart so both fixtures exist before the baseline scan.
        server.stop().unwrap();
        let server = _workspace.start_preview(0).unwrap();
        let generation = || {
            let response = String::from_utf8(fetch(&server, ".nexo-reload")).unwrap();
            response
                .split_once("\r\n\r\n")
                .unwrap()
                .1
                .parse::<u64>()
                .unwrap()
        };
        let wait_after = |previous| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let current = generation();
                if current > previous {
                    break current;
                }
                assert!(Instant::now() < deadline, "unchanged generation {current}");
                thread::sleep(Duration::from_millis(60));
            }
        };
        assert_eq!(wait_after(0), 1);
        let html = String::from_utf8(fetch(&server, "")).unwrap();
        assert!(html.contains(&format!(
            "src=\"{}.nexo-reload.js\" data-generation=\"1\"",
            prefix(&server)
        )));
        assert_eq!(generation(), 1);
        assert!(fetch(&server, ".nexo-reload.js").ends_with(RELOAD_SCRIPT));
        let host = server.address.to_string();
        assert!(request(&server, "GET", "/wrong/.nexo-reload", &host).starts_with(b"HTTP/1.1 404"));
        let route = format!("{}.nexo-reload", prefix(&server));
        assert!(request(&server, "GET", &route, "example.org").starts_with(b"HTTP/1.1 400"));

        fs::write(&css, "body { color: blue }").unwrap();
        let css_generation = wait_after(1);
        fs::write(root.path().join("index.html"), "<p>Updated</p>").unwrap();
        wait_after(css_generation);
        thread::scope(|scope| {
            for _ in 0..WORKERS * 2 {
                scope.spawn(|| assert!(generation() > 1));
            }
            assert!(fetch(&server, "site.css").ends_with(b"body { color: blue }"));
        });
        assert_eq!(
            fs::read(root.path().join("index.html")).unwrap(),
            b"<p>Updated</p>"
        );
        server.stop().unwrap();
    }
    #[test]
    fn rejects_wrong_authority_session_and_methods() {
        let (_root, _w, s) = setup();
        let host = s.address.to_string();
        for wrong in [
            "example.org",
            "localhost",
            &format!("{host}\r\nHost: {host}"),
        ] {
            assert!(request(&s, "GET", prefix(&s), wrong).starts_with(b"HTTP/1.1 400"));
        }
        assert!(request(&s, "GET", "/index.html", &host).starts_with(b"HTTP/1.1 404"));
        assert!(request(&s, "POST", prefix(&s), &host).starts_with(b"HTTP/1.1 405"));
        s.stop().unwrap();
    }
    #[test]
    fn rejects_ambiguous_paths_and_oversized_files() {
        for path in [
            "../a.js",
            "%2e%2e/a.js",
            "%252e%252e/a.js",
            "x%5ca.js",
            "%2fa.js",
            "a//b.js",
            "C:/a.js",
            "dir/x:stream.js",
            "x%00.js",
            "%ff.js",
            "CON.js",
            ".git/config.json",
            ".nexo/reservations.json",
            "node_modules/a.js",
            "a.exe",
            "index.html.",
        ] {
            assert!(resource(&format!("/s/{path}"), "/s/").is_none(), "{path}");
        }
        let (root, _w, s) = setup();
        fs::File::create(root.path().join("large.png"))
            .unwrap()
            .set_len(MAX_FILE + 1)
            .unwrap();
        assert!(fetch(&s, "large.png").starts_with(b"HTTP/1.1 404"));
        s.stop().unwrap();
    }
    #[test]
    fn port_conflict_and_shutdown_with_idle_clients() {
        let (_root, w, s) = setup();
        let port = s.port();
        assert!(w.start_preview(port).is_err());
        let _clients: Vec<_> = (0..WORKERS)
            .map(|_| TcpStream::connect(s.address).unwrap())
            .collect();
        thread::sleep(Duration::from_millis(80));
        let start = Instant::now();
        s.stop().unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        let restarted = w.start_preview(port).unwrap();
        restarted.stop().unwrap();
    }
    #[test]
    fn rejects_external_junction_and_hardlink() {
        let (root, _w, s) = setup();
        let outside = tempfile::tempdir().unwrap();
        let private = outside.path().join("private.html");
        fs::write(&private, "private").unwrap();
        fs::hard_link(&private, root.path().join("linked.html")).unwrap();
        let link = root.path().join("alias");
        let status=std::process::Command::new("powershell.exe")
            .args(["-NoProfile","-NonInteractive","-Command","New-Item -ItemType Junction -Path $env:NEXO_LINK -Target $env:NEXO_DEST -ErrorAction Stop | Out-Null"])
            .env("NEXO_LINK",&link).env("NEXO_DEST",outside.path()).status().unwrap();
        assert!(status.success());
        let response = fetch(&s, "alias/private.html");
        fs::remove_dir(link).unwrap();
        assert!(response.starts_with(b"HTTP/1.1 404"));
        assert!(fetch(&s, "linked.html").starts_with(b"HTTP/1.1 404"));
        s.stop().unwrap();
    }
}
