#![cfg(windows)]
use nexo_lsp::{
    Feature,
    editor::{Results, Snapshot, Version},
    stdio::{Profile, Server},
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires installed NEXO_NODE and NEXO_TS paths"]
fn editor_receives_typed_typescript_results() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("editor-bridge-{}", std::process::id()));
    fs::create_dir_all(root.parent().unwrap()).unwrap();
    fs::create_dir(&root).unwrap();
    let fixture = Fixture(root);
    let model = "export const demo = { title: 42 };\r\n";
    let source = "import {demo} from './model';\r\nconst n: string = 1;\r\n/*🙂*/ demo.ti";
    fs::write(
        fixture.0.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"noEmit":true},"include":["*.ts"]}"#,
    )
    .unwrap();
    fs::write(fixture.0.join("model.ts"), model).unwrap();
    fs::write(fixture.0.join("app.ts"), source).unwrap();
    let env = |key: &str| PathBuf::from(std::env::var_os(key).unwrap());
    let mut s = Server::start(
        &env("NEXO_NODE"),
        &env("NEXO_TS"),
        &fixture.0,
        Profile::TypeScript,
    )
    .unwrap();
    let a = s.open(Path::new("model.ts"), model).unwrap();
    let b = s.open(Path::new("app.ts"), source).unwrap();
    let version = Version {
        generation: 1,
        document: 10,
        revision: 1,
        lsp: 1,
    };
    let dest = Snapshot::new(version, &a, model).unwrap();
    let doc = Snapshot::new(
        Version {
            document: 11,
            ..version
        },
        &b,
        source,
    )
    .unwrap();
    let r = doc
        .request(1, Feature::Completion, source.len() - 2..source.len())
        .unwrap();
    let Results::Completion { items, .. } = r
        .query(&mut s, &doc, &[&dest])
        .unwrap()
        .take(Some(&r))
        .unwrap()
    else {
        panic!()
    };
    let edit = items
        .iter()
        .find(|i| i.label == "title")
        .unwrap()
        .edit
        .as_ref()
        .unwrap();
    assert_eq!(&source[edit.range.clone()], "ti");
    assert_eq!(edit.text, "title");
    let pos = source.rfind("demo").unwrap() + 1;
    let r = doc.request(2, Feature::Hover, pos..pos).unwrap();
    let Results::Hover(Some(hover)) = r.query(&mut s, &doc, &[]).unwrap().take(Some(&r)).unwrap()
    else {
        panic!()
    };
    assert!(hover.text.contains("demo"));
    let r = doc.request(3, Feature::Definition, pos..pos).unwrap();
    let Results::Definitions(defs) = r
        .query(&mut s, &doc, &[&dest])
        .unwrap()
        .take(Some(&r))
        .unwrap()
    else {
        panic!()
    };
    assert!(
        defs.iter()
            .any(|d| d.target == version && &model[d.range.clone()] == "demo")
    );
    let end = Instant::now() + Duration::from_secs(12);
    loop {
        let diag = doc.next_diagnostics(&mut s, end).unwrap();
        if diag.entries.iter().any(|e| &source[e.range.clone()] == "n") {
            break;
        }
    }
    s.close(&b).unwrap();
    s.close(&a).unwrap();
    s.shutdown().unwrap();
}
