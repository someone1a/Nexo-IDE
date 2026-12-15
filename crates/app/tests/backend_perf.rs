//! Run explicitly in Release. These are backend timings, never input-to-frame latency.
#![cfg(windows)]
use nexo_contracts::{Edit, TextRange};
use nexo_editor_core::{DocumentBuffer, EditHistory};
use nexo_workspace::{WorkspaceFiles, search::SearchQuery};
use std::{
    fs,
    hint::black_box,
    path::Path,
    sync::{atomic::AtomicBool, mpsc::sync_channel},
    time::Instant,
};

const SAMPLES: usize = 20;
fn measure<T>(
    metric: &str,
    units: usize,
    mut operation: impl FnMut() -> T,
    mut check: impl FnMut(T),
) {
    check(operation());
    let mut times = [0u128; SAMPLES];
    for time in &mut times {
        let start = Instant::now();
        let value = black_box(operation());
        *time = start.elapsed().as_nanos();
        check(value);
    }
    times.sort_unstable();
    let ms = |i: usize| times[i] as f64 / 1_000_000.;
    println!(
        "{metric},{units},{SAMPLES},{:.5},{:.5},{:.5}",
        (ms(9) + ms(10)) / 2.,
        ms(18),
        ms(19)
    );
}

#[test]
#[ignore = "explicit backend performance run, use --release --nocapture"]
fn warmed_workspace() {
    if cfg!(debug_assertions) {
        panic!("run this measurement with --release");
    }
    println!("metric,units,samples,median_ms,p95_ms,max_ms");
    let dir = tempfile::tempdir().unwrap();
    let file = Path::new("fixture.ts");
    let mut line = String::from("const título = '🙂';");
    line.push_str(&" ".repeat(62 - line.len()));
    line.push_str("\r\n");
    assert_eq!(line.len(), 64);
    let workspace = WorkspaceFiles::open(dir.path()).unwrap();
    for mib in [1, 5, 10] {
        let size = mib * 1024 * 1024;
        let text = line.repeat(size / 64);
        fs::write(dir.path().join(file), &text).unwrap();
        measure(
            "open_mib",
            mib,
            || {
                let opened = workspace.read(file).unwrap();
                DocumentBuffer::new(opened.text())
            },
            |buffer| {
                assert_eq!(buffer.len_bytes(), size);
                assert_eq!(buffer.line_count(), size / 64 + 1);
            },
        );
        let mut history = EditHistory::new(DocumentBuffer::new(&text));
        let edit = Edit {
            range: TextRange(size / 2..size / 2),
            replacement: "ñ".into(),
        };
        measure(
            "insert_undo_mib",
            mib,
            || {
                history
                    .apply_transaction(history.revision(), std::slice::from_ref(&edit))
                    .unwrap();
                let inserted = history.buffer().len_bytes();
                assert!(history.undo().unwrap());
                (inserted, history.buffer().len_bytes())
            },
            |sizes| assert_eq!(sizes, (size + 2, size)),
        );
        let doc = history.buffer();
        let offsets: Vec<_> = (0..1000)
            .map(|n| ((n * 7919) % (size / 64)) * 64 + 6)
            .collect();
        measure(
            "navigate_1000_mib",
            mib,
            || {
                offsets
                    .iter()
                    .map(|&byte| doc.byte_offset(doc.position(byte).unwrap()).unwrap())
                    .sum::<usize>()
            },
            |sum| assert_eq!(sum, offsets.iter().sum::<usize>()),
        );
    }
    let tree = tempfile::tempdir().unwrap();
    let payload = format!("{}needle\r\n", line.repeat(64));
    let count = 256;
    for index in 0..count {
        let folder = tree.path().join(format!("module-{}", index / 16));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(format!("component-{index}.ts")), &payload).unwrap();
    }
    let files = WorkspaceFiles::open(tree.path()).unwrap();
    let stop = AtomicBool::new(false);
    let query = SearchQuery::compile("needle", false, true, &[]).unwrap();
    measure(
        "search_files",
        count,
        || {
            let (tx, rx) = sync_channel(count + 1);
            let result = query.global(&files, &stop, &tx).unwrap();
            (result, rx)
        },
        |(summary, rx)| {
            assert!(!summary.truncated);
            assert_eq!((summary.hits, summary.skipped), (count, 0));
            let mut paths = std::collections::BTreeSet::new();
            for hit in rx.try_iter() {
                assert_eq!(&payload[hit.bytes], "needle");
                paths.insert(hit.path);
            }
            assert_eq!(paths.len(), count);
        },
    );
    measure(
        "index_files",
        count,
        || files.file_index(&stop).unwrap(),
        |index| assert_eq!(index.paths().len(), count),
    );
}
