#![cfg(windows)]
use nexo_lsp::stdio::{Profile, Server};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

fn config(key: &str) -> PathBuf {
    std::env::var_os(key)
        .unwrap_or_else(|| panic!("set {key}"))
        .into()
}
struct Fixture(PathBuf);
impl Fixture {
    fn new(mode: &str, file: &str, text: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("nexo-lsp-{}-{mode}", std::process::id()));
        fs::create_dir_all(root.parent().unwrap()).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join(file), text).unwrap();
        Self(root)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires NEXO_NODE"]
fn child_protocol() {
    for mode in ["incremental", "full", "bad", "hang"] {
        let fixture = Fixture::new(mode, "test.ts", "🙂ab");
        let result = Server::start(
            &config("NEXO_NODE"),
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/server.cjs"),
            &fixture.0,
            Profile::TypeScript,
        );
        if mode == "bad" {
            assert!(matches!(result,Err(e) if e.kind()==ErrorKind::InvalidData));
            continue;
        }
        let mut s = result.unwrap();
        assert_eq!(s.incremental(), mode != "full");
        assert!(s.open(Path::new("../test.ts"), "").is_err());
        let key = s.open(Path::new("test.ts"), "🙂ab").unwrap();
        assert!(s.change(&key, 0, 4..5, "x").is_err());
        assert!(s.change(&key, 1, 2..5, "x").is_err());
        assert_eq!(s.change(&key, 1, 4..5, "x").unwrap(), 2);
        assert!(s.sync_snapshot(&key, 1, "🙂xb").is_err());
        assert!(
            s.sync_snapshot(&key, 2, &"x".repeat(512 * 1024 + 1))
                .is_err()
        );
        assert_eq!(s.sync_snapshot(&key, 2, "🙂xb").unwrap(), 2);
        assert_eq!(s.sync_snapshot(&key, 2, "🙂\r\n中").unwrap(), 3);
        assert_eq!(s.sync_snapshot(&key, 3, "").unwrap(), 4);
        s.close(&key).unwrap();
        if mode == "hang" {
            assert_eq!(s.shutdown().unwrap_err().kind(), ErrorKind::TimedOut);
        } else {
            s.shutdown().unwrap();
        }
    }
}
fn smoke(mode: &str, file: &str, text: &str, script: PathBuf, profile: Profile) {
    let fixture = Fixture::new(mode, file, text);
    let mut s = Server::start(&config("NEXO_NODE"), &script, &fixture.0, profile).unwrap();
    eprintln!("{mode} sync={}", s.capabilities()["textDocumentSync"]);
    let key = s.open(Path::new(file), text).unwrap();
    s.change(&key, 1, 0..0, " ").unwrap();
    if mode == "angular" {
        let template = Path::new("app.html");
        fs::write(fixture.0.join(template), "{{ title }}").unwrap();
        let html = s.open(template, "{{ title }}").unwrap();
        s.change(&html, 1, 3..8, "name").unwrap();
        s.close(&html).unwrap();
    } else {
        let (snippet, label) = match mode {
            "html" => ("<di", "div"),
            "css" => ("div { col", "color"),
            _ => ("const demo = { title: 42 }; demo.", "title"),
        };
        s.change(&key, 2, 0..text.len() + 1, snippet).unwrap();
        let response = s
            .query(&key, 3, nexo_lsp::Feature::Completion, snippet.len())
            .unwrap();
        let items = response
            .as_array()
            .or_else(|| response["items"].as_array())
            .unwrap();
        assert!(
            items.iter().any(|v| v["label"] == label),
            "missing {label}, got {} items",
            items.len()
        );
        if matches!(mode, "ts" | "js") {
            let byte = snippet.rfind("demo").unwrap() + 1;
            let hover = s.query(&key, 3, nexo_lsp::Feature::Hover, byte).unwrap();
            assert!(hover["contents"].to_string().contains("demo"));
            let def = s
                .query(&key, 3, nexo_lsp::Feature::Definition, byte)
                .unwrap();
            assert_eq!(def[0]["range"]["start"]["character"], 6);
        }
    }
    s.close(&key).unwrap();
    s.shutdown().unwrap();
}
#[test]
#[ignore = "requires NEXO_NODE and NEXO_HTML"]
fn html() {
    smoke(
        "html",
        "index.html",
        "<div></div>",
        config("NEXO_HTML"),
        Profile::Html,
    );
}
#[test]
#[ignore = "requires NEXO_NODE and NEXO_CSS"]
fn css() {
    smoke(
        "css",
        "style.css",
        "div { color: red; }",
        config("NEXO_CSS"),
        Profile::Css,
    );
}
#[test]
#[ignore = "requires NEXO_NODE and NEXO_TS pointing to the JS entry point"]
fn typescript() {
    smoke(
        "js",
        "app.js",
        "const n = 1;",
        config("NEXO_TS"),
        Profile::TypeScript,
    );
    smoke(
        "ts",
        "app.ts",
        "const n = 2;",
        config("NEXO_TS"),
        Profile::TypeScript,
    );
}
#[test]
#[ignore = "requires NEXO_NODE and NEXO_ANGULAR extension root"]
fn angular() {
    let root = config("NEXO_ANGULAR");
    smoke(
        "angular",
        "app.ts",
        "export class App {}",
        root.join("server/index.js"),
        Profile::Angular {
            typescript: &root,
            angular: &root,
        },
    );
}
