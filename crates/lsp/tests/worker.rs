#![cfg(windows)]
use nexo_lsp::{
    Feature,
    editor::Results,
    worker::{Config, Document, Language, Operation, Output, Ticket, Worker},
};
use std::{
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::mpsc::TryRecvError,
    thread,
    time::{Duration, Instant},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        fs::create_dir_all(root).unwrap();
        let root = root.join(format!("lsp-worker-{}-{name}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("app.ts"), "disk").unwrap();
        Self(root)
    }

    fn worker(&self) -> Worker {
        Worker::spawn(Config {
            node: std::env::var_os("NEXO_NODE").expect("set NEXO_NODE").into(),
            script: Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/worker_server.cjs"),
            workspace: self.0.clone(),
            language: Language::TypeScript,
        })
        .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn doc(revision: u64, text: &str) -> Document {
    Document {
        id: 1,
        revision,
        path: "app.ts".into(),
        text: text.into(),
    }
}

fn hover() -> Operation {
    Operation::Query {
        serial: 1,
        feature: Feature::Hover,
        prefix: 0..0,
    }
}

fn wait<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(result) = poll() {
            return result;
        }
        assert!(Instant::now() < deadline, "worker did not complete");
        thread::sleep(Duration::from_millis(10));
    }
}

fn result(ticket: Ticket) -> io::Result<Output> {
    wait(|| match ticket.try_result() {
        Ok(result) => Some(result),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => panic!("worker disconnected"),
    })
}

#[test]
#[ignore = "requires NEXO_NODE"]
fn lazy_snapshot_queries_and_diagnostics() {
    let fixture = Fixture::new("queries");
    fixture.worker().shutdown().unwrap();
    assert!(!fixture.0.join("started").exists());

    let worker = fixture.worker();
    let output = result(worker.submit(doc(3, "older"), hover()).unwrap()).unwrap();
    let Output::Query {
        version,
        results: Results::Hover(Some(hover_result)),
    } = output
    else {
        panic!("{output:?}");
    };
    assert_eq!(
        (version.revision, version.lsp, hover_result.text.as_str()),
        (3, 1, "older")
    );

    let latest = "🙂title";
    let completion = Operation::Query {
        serial: 2,
        feature: Feature::Completion,
        prefix: 4..9,
    };
    let output = result(worker.submit(doc(8, latest), completion).unwrap()).unwrap();
    let Output::Query {
        version,
        results: Results::Completion { items, .. },
    } = output
    else {
        panic!("{output:?}");
    };
    assert_eq!(
        (version.revision, version.lsp, items[0].label.as_str()),
        (8, 2, latest)
    );
    assert_eq!(
        result(worker.submit(doc(7, "stale"), hover()).unwrap())
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    let output = result(
        worker
            .submit(doc(8, latest), Operation::Diagnostics)
            .unwrap(),
    )
    .unwrap();
    let Output::Diagnostics(diagnostic) = output else {
        panic!("{output:?}")
    };
    assert_eq!(diagnostic.observed, version);
    assert!(!diagnostic.provisional);
    assert_eq!(diagnostic.entries[0].range, 0..4);
    assert_eq!(diagnostic.entries[0].message, latest);

    worker.close_document(1).unwrap();
    wait(|| fixture.0.join("closed").exists().then_some(()));
    worker.shutdown().unwrap();
    assert!(fixture.0.join("exited").exists());
}

#[test]
#[ignore = "requires NEXO_NODE"]
fn cancellation_releases_blocked_worker_and_bounds_queue() {
    let fixture = Fixture::new("cancel");
    let worker = fixture.worker();
    let blocked = worker.submit(doc(1, "block"), hover()).unwrap();
    wait(|| fixture.0.join("blocked").exists().then_some(()));
    let pending: Vec<_> = (0..8)
        .map(|_| worker.submit(doc(2, "queued"), hover()).unwrap())
        .collect();
    assert!(
        matches!(worker.submit(doc(3, "full"), hover()), Err(e) if e.kind() == ErrorKind::WouldBlock)
    );
    drop(pending);
    blocked.cancel();
    assert_eq!(result(blocked).unwrap_err().kind(), ErrorKind::Interrupted);
    let fresh = wait(|| match worker.submit(doc(4, "fresh"), hover()) {
        Ok(ticket) => Some(ticket),
        Err(error) if error.kind() == ErrorKind::WouldBlock => None,
        Err(error) => panic!("{error}"),
    });
    let output = result(fresh).unwrap();
    let Output::Query {
        results: Results::Hover(Some(hover)),
        ..
    } = output
    else {
        panic!("{output:?}");
    };
    assert_eq!(hover.text, "fresh");
    assert_eq!(
        fs::read_to_string(fixture.0.join("started"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    worker.shutdown().unwrap();

    let fixture = Fixture::new("switch");
    let worker = fixture.worker();
    let _ticket = worker.submit(doc(1, "block"), self::hover()).unwrap();
    wait(|| fixture.0.join("blocked").exists().then_some(()));
    let start = Instant::now();
    worker.shutdown().unwrap();
    assert!(start.elapsed() < Duration::from_secs(2));
}
