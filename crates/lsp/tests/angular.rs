#![cfg(windows)]
use nexo_lsp::{
    Feature, position,
    stdio::{Profile, Server},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use url::Url;

fn setting(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("set {name}"))
        .into()
}
struct Project(PathBuf);
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const TS: &str = "import {Component,Input} from '@angular/core';\r\n@Component({selector:'app-card', standalone:true, template:'{{ caption }}'})\r\nexport class Card { @Input() caption = ''; }\r\n@Component({selector:'app-root', standalone:true, imports:[Card], templateUrl:'./app.html'})\r\nexport class App { title = 'ready'; }\r\n";
const HTML: &str = "<p>🙂</p>\r\n🙂 <app-card [caption]=\"title\"></app-card> {{ title }}\r\n";

impl Project {
    fn new(label: &str, installed: &Path) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("angular-{}-{label}", std::process::id()));
        fs::create_dir_all(dir.parent().unwrap()).unwrap();
        fs::create_dir(&dir).unwrap();
        let project = Self(dir);
        let deps = installed.join("node_modules");
        let core = deps.join("@angular/core");
        let pkg: Value =
            serde_json::from_slice(&fs::read(core.join("package.json")).unwrap()).unwrap();
        eprintln!("Angular core {}", pkg["version"]);
        let options = json!({"compilerOptions":{
            "target":"ES2022","module":"ESNext","moduleResolution":"bundler",
            "strict":true,"experimentalDecorators":true,"skipLibCheck":true,
            "types":[],"noEmit":true,"paths":{"@angular/core":[core.join("types/core.d.ts")]}
        },"angularCompilerOptions":{"strictTemplates":true},"files":["app.ts"]});
        fs::write(project.0.join("tsconfig.json"), options.to_string()).unwrap();
        fs::write(project.0.join("app.ts"), TS).unwrap();
        fs::write(project.0.join("app.html"), HTML).unwrap();
        project
    }
}
fn same_path(v: &Value, key: &str) -> bool {
    let path = |s: &str| Url::parse(s).unwrap().to_file_path().unwrap();
    path(v.as_str().unwrap()) == path(key)
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(16)
}

#[test]
#[ignore = "requires local Angular extension, Node and two installed Angular projects"]
fn angular_external_template() {
    let ext = setting("NEXO_ANGULAR");
    let node = setting("NEXO_NODE");
    let mut previous_uri = None;
    for label in ["NEXO_PROJECT_A", "NEXO_PROJECT_B"] {
        let installed = setting(label);
        let project = Project::new(label, &installed);
        let mut server = Server::start(
            &node,
            &ext.join("server/index.js"),
            &project.0,
            Profile::Angular {
                typescript: &installed,
                angular: &ext,
            },
        )
        .unwrap();
        assert!(server.incremental());
        let ts = server.open(Path::new("app.ts"), TS).unwrap();
        let html = server.open(Path::new("app.html"), HTML).unwrap();
        if let Some(old) = previous_uri.as_deref() {
            assert!(server.query(old, 1, Feature::Hover, 0).is_err());
        }
        previous_uri = Some(html.clone());
        let at = HTML.rfind("title").unwrap();
        let hover = server.query(&html, 1, Feature::Hover, at + 1).unwrap();
        assert!(hover["contents"].to_string().contains("App.title: string"));
        let def = server.query(&html, 1, Feature::Definition, at + 1).unwrap();
        assert!(same_path(&def[0]["uri"], &ts), "{def}");
        assert_eq!(def[0]["range"]["start"]["line"], 4);
        let template = server
            .query(
                &ts,
                1,
                Feature::Definition,
                TS.find("app.html").unwrap() + 1,
            )
            .unwrap();
        assert!(same_path(&template[0]["uri"], &html), "{template}");
        let binding = HTML.find("caption").unwrap();
        server
            .change(&html, 1, binding + 2..binding + 7, "")
            .unwrap();
        let completion = server
            .query(&html, 2, Feature::Completion, binding + 2)
            .unwrap();
        let items = completion
            .as_array()
            .or_else(|| completion["items"].as_array())
            .unwrap();
        assert!(
            items
                .iter()
                .any(|i| i["label"].as_str().is_some_and(|s| s.contains("caption"))),
            "{} items",
            items.len()
        );
        server
            .change(&html, 2, binding + 2..binding + 2, "ption")
            .unwrap();
        let bad = HTML.replacen("{{ title }}", "{{ missing }}", 1);
        let v = server.change(&html, 3, at..at + 5, "missing").unwrap();
        assert!(server.query(&html, 3, Feature::Hover, at).is_err());
        let end = deadline();
        loop {
            let d = server.next_diagnostics(&html, v, end).unwrap();
            if let Some(issue) = d
                .items
                .iter()
                .find(|d| d["message"].to_string().contains("missing"))
            {
                let (line, character) = position(&bad, at).unwrap();
                assert_eq!(issue["code"], 2339);
                assert_eq!(
                    issue["range"]["end"],
                    json!({"line":line,"character":character+7})
                );
                assert_eq!(
                    issue["range"]["start"],
                    json!({"line":line,"character":character})
                );
                break;
            }
        }
        let v = server.change(&html, v, at..at + 7, "title").unwrap();
        let clear = server.next_diagnostics(&html, v, deadline()).unwrap();
        assert!(clear.items.is_empty(), "{clear:?}");
        let value = TS.find("'ready'").unwrap();
        server.change(&ts, 1, value..value + 7, "42").unwrap();
        let hover = server.query(&html, v, Feature::Hover, at + 1).unwrap();
        assert!(
            hover["contents"].to_string().contains("App.title: number"),
            "{hover}"
        );
        let end = deadline();
        loop {
            let d = server.next_diagnostics(&html, v, end).unwrap();
            if d.items.iter().any(|item| item["code"] == 2322) {
                break;
            }
        }
        server.change(&ts, 2, value..value + 2, "'ready'").unwrap();
        let end = deadline();
        while !server
            .next_diagnostics(&html, v, end)
            .unwrap()
            .items
            .is_empty()
        {}
        assert_eq!(fs::read_to_string(project.0.join("app.ts")).unwrap(), TS);
        assert_eq!(
            fs::read_to_string(project.0.join("app.html")).unwrap(),
            HTML
        );
        server.close(&html).unwrap();
        server.close(&ts).unwrap();
        server.shutdown().unwrap();
    }
}
