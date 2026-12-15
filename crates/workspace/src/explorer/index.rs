//! Windows file index. Snapshots are observations, never authorization to open a path.
use super::{
    Dir, Error, ExplorerEntryStamp as Stamp, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, Kind,
    WorkspaceFiles, is_explorer_recovery_name, map_io, open_entry, options, pin_directory, stamp,
    validate_name,
};
#[path = "path_completion.rs"]
mod path_completion;
pub use nexo_contracts::explorer::{PathContext, PathSuggestion};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TrySendError},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const MAX_ENTRIES: usize = 100_000;
const MAX_PATH_BYTES: usize = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanError {
    Limit,
    Cancelled,
    Workspace(Error),
}
impl From<Error> for ScanError {
    fn from(value: Error) -> Self {
        Self::Workspace(value)
    }
}
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FileIndex {
    files: BTreeMap<PathBuf, Stamp>,
    directories: BTreeSet<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Change<'a> {
    Added(&'a Path),
    Removed(&'a Path),
    Modified(&'a Path),
    Replaced(&'a Path),
    /// Compare the two snapshots as well if content changes during the move.
    Renamed {
        from: &'a Path,
        to: &'a Path,
        modified: bool,
    },
}

type Identity = (u64, [u8; 16], i64);
fn identity(s: &Stamp) -> Identity {
    (s.volume, s.file_id, s.created)
}

impl FileIndex {
    pub fn paths(&self) -> impl ExactSizeIterator<Item = &Path> {
        self.files.keys().map(PathBuf::as_path)
    }
    pub fn version(&self, path: &Path) -> Option<&Stamp> {
        self.files.get(path)
    }
    pub fn directories(&self) -> &BTreeSet<PathBuf> {
        &self.directories
    }

    // Count all aliases, including unchanged paths. Never infer a move from
    // ambiguous hard links or reuse of the name of a replaced file.
    fn identities(&self) -> BTreeMap<Identity, Option<&Path>> {
        let mut ids = BTreeMap::new();
        for (path, s) in &self.files {
            ids.entry(identity(s))
                .and_modify(|slot| *slot = None)
                .or_insert(Some(path.as_path()));
        }
        ids
    }
    pub fn changes_since<'a>(&'a self, old: &'a Self) -> Vec<Change<'a>> {
        let before = old.identities();
        let after = self.identities();
        let mut changes = Vec::new();
        for (path, prior) in &old.files {
            match self.files.get(path) {
                Some(now) if identity(prior) != identity(now) => {
                    changes.push(Change::Replaced(path))
                }
                Some(now) if now != prior => changes.push(Change::Modified(path)),
                Some(_) => {}
                None => {
                    let id = identity(prior);
                    if let (Some(Some(_)), Some(Some(to))) = (before.get(&id), after.get(&id))
                        && !old.files.contains_key(*to)
                    {
                        let now = &self.files[*to];
                        changes.push(Change::Renamed {
                            from: path,
                            to,
                            modified: now.modified != prior.modified || now.size != prior.size,
                        });
                    } else {
                        changes.push(Change::Removed(path));
                    }
                }
            }
        }
        for (path, now) in &self.files {
            if old.files.contains_key(path) {
                continue;
            }
            let id = identity(now);
            if let (Some(Some(from)), Some(Some(_))) = (before.get(&id), after.get(&id))
                && !self.files.contains_key(*from)
            {
                continue;
            }
            changes.push(Change::Added(path));
        }
        changes
    }
}

struct Scan<'a> {
    cancelled: &'a AtomicBool,
    entries: usize,
    bytes: usize,
    index: FileIndex,
}
impl Scan<'_> {
    fn check(&self) -> Result<(), ScanError> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(ScanError::Cancelled)
        } else {
            Ok(())
        }
    }
    fn visit(&mut self, dir: &Dir, parent: &Path, depth: usize) -> Result<(), ScanError> {
        self.check()?;
        if depth > MAX_DEPTH {
            return Err(ScanError::Limit);
        }
        for item in dir.entries().map_err(map_io)? {
            self.check()?;
            self.entries = self.entries.checked_sub(1).ok_or(ScanError::Limit)?;
            let item = item.map_err(map_io)?;
            let name = item.file_name();
            if [
                ".git",
                ".nexo",
                "node_modules",
                "dist",
                ".angular",
                "coverage",
                "target",
            ]
            .iter()
            .any(|n| name.eq_ignore_ascii_case(n))
                || is_explorer_recovery_name(&name)
            {
                continue;
            }
            validate_name(&name)?;
            let path = parent.join(&name);
            self.bytes = self
                .bytes
                .checked_sub(path.as_os_str().len())
                .ok_or(ScanError::Limit)?;
            // Resolve one component beneath a pinned parent. Never follow
            // reparse points, even if the entry changed after enumeration.
            let handle = match open_entry(dir, &name, &options(FILE_READ_ATTRIBUTES)) {
                Ok(file) => file,
                Err(Error::OutsideWorkspace) => continue,
                Err(e) => return Err(e.into()),
            };
            let (kind, version) = stamp(&handle)?;
            match kind {
                Kind::File => {
                    if self.index.files.insert(path, version).is_some() {
                        return Err(Error::Conflict.into());
                    }
                }
                Kind::Directory => {
                    let child = open_entry(
                        dir,
                        &name,
                        &options(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES),
                    )?;
                    let (kind, again) = stamp(&child)?;
                    if kind != Kind::Directory || identity(&again) != identity(&version) {
                        return Err(Error::Conflict.into());
                    }
                    let child = Dir::from_std_file(child.into_std());
                    self.visit(&child, &path, depth + 1)?;
                    self.index.directories.insert(path);
                }
            }
        }
        Ok(())
    }
}

impl WorkspaceFiles {
    /// Blocking, for a worker only. A failed scan never returns a partial index.
    pub fn file_index(&self, cancelled: &AtomicBool) -> Result<FileIndex, ScanError> {
        let mut scan = Scan {
            cancelled,
            entries: MAX_ENTRIES,
            bytes: MAX_PATH_BYTES,
            index: FileIndex::default(),
        };
        scan.check()?;
        let root = pin_directory(&self.root, Path::new(""))?;
        scan.visit(&root[0], Path::new(""), 0)?;
        scan.check()?;
        Ok(scan.index)
    }

    /// Emits the initial snapshot, changes and recovery after an error.
    /// Polling coalesces intermediate states, so this is not a filesystem journal.
    pub fn watch_files(self: &Arc<Self>, interval: Duration) -> io::Result<Watcher> {
        if interval < Duration::from_millis(100) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let workspace = Arc::clone(self);
        let (tx, updates) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancelled);
        let worker = thread::Builder::new()
            .name("nexo-file-index".into())
            .spawn(move || {
                let mut sent = None;
                while !stop.load(Ordering::Acquire) {
                    let next = workspace.file_index(&stop).map(Arc::new);
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if sent.as_ref() != Some(&next) {
                        match tx.try_send(next.clone()) {
                            Ok(()) => sent = Some(next),
                            Err(TrySendError::Full(_)) => {} // Retry from last delivered state.
                            Err(TrySendError::Disconnected(_)) => break,
                        }
                    }
                    thread::park_timeout(interval);
                }
            })?;
        Ok(Watcher {
            updates,
            cancelled,
            worker,
        })
    }
}

pub type Update = Result<Arc<FileIndex>, ScanError>;
pub struct Watcher {
    updates: Receiver<Update>,
    cancelled: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}
impl Watcher {
    pub fn updates(&self) -> &Receiver<Update> {
        &self.updates
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.worker.thread().unpark();
    }
    pub fn is_finished(&self) -> bool {
        self.worker.is_finished()
    }
}
impl Drop for Watcher {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Instant};
    fn snapshot(w: &WorkspaceFiles) -> FileIndex {
        w.file_index(&AtomicBool::new(false)).unwrap()
    }

    #[test]
    fn indexes_unicode_and_distinguishes_rename_replacement_and_delete() {
        let root = tempfile::tempdir().unwrap();
        let p = root.path();
        fs::create_dir(p.join("src")).unwrap();
        for name in [
            "node_modules",
            ".GIT",
            ".nexo",
            "dist",
            "coverage",
            "target",
            ".angular",
        ] {
            fs::create_dir(p.join(name)).unwrap();
            fs::write(p.join(name).join("ignored"), "").unwrap();
        }
        fs::write(p.join(".nexo-save-staging"), "").unwrap();
        let a = Path::new("src/árbol.ts");
        let b = Path::new("src/🌱.ts");
        fs::write(p.join(a), "one").unwrap();
        let w = WorkspaceFiles::open(p).unwrap();
        let first = snapshot(&w);
        assert_eq!(first.paths().collect::<Vec<_>>(), [a]);
        fs::rename(p.join(a), p.join(b)).unwrap();
        let second = snapshot(&w);
        assert_eq!(
            second.changes_since(&first),
            [Change::Renamed {
                from: a,
                to: b,
                modified: false
            }]
        );
        fs::write(p.join("tmp"), "two").unwrap();
        fs::rename(p.join("tmp"), p.join(b)).unwrap();
        let third = snapshot(&w);
        assert_eq!(third.changes_since(&second), [Change::Replaced(b)]);
        fs::remove_file(p.join(b)).unwrap();
        assert_eq!(snapshot(&w).changes_since(&third), [Change::Removed(b)]);
    }

    #[test]
    fn hard_links_do_not_imply_unambiguous_moves() {
        let root = tempfile::tempdir().unwrap();
        let p = root.path();
        fs::write(p.join("a"), "data").unwrap();
        fs::hard_link(p.join("a"), p.join("alias")).unwrap();
        let w = WorkspaceFiles::open(p).unwrap();
        let old = snapshot(&w);
        fs::rename(p.join("a"), p.join("b")).unwrap();
        let new = snapshot(&w);
        let changes = new.changes_since(&old);
        assert!(changes.contains(&Change::Added(Path::new("b"))));
        assert!(changes.contains(&Change::Removed(Path::new("a"))));
        assert!(!changes.iter().any(|c| matches!(c, Change::Renamed { .. })));
    }

    #[test]
    fn junctions_are_never_indexed() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("private"), "").unwrap();
        let link = root.path().join("link");
        let status=std::process::Command::new("powershell.exe")
            .args(["-NoProfile","-NonInteractive","-Command","New-Item -ItemType Junction -Path $env:NEXO_LINK -Target $env:NEXO_DEST -ErrorAction Stop | Out-Null"])
            .env("NEXO_LINK",&link).env("NEXO_DEST",other.path()).status().unwrap();
        assert!(status.success());
        let w = WorkspaceFiles::open(root.path()).unwrap();
        let result = w.file_index(&AtomicBool::new(false));
        fs::remove_dir(link).unwrap();
        assert_eq!(result.unwrap().paths().len(), 0);
    }

    #[test]
    fn cancellation_and_scan_budgets_are_explicit() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("one"), "a").unwrap();
        let w = WorkspaceFiles::open(root.path()).unwrap();
        assert_eq!(
            w.file_index(&AtomicBool::new(true)),
            Err(ScanError::Cancelled)
        );
        for (entries, bytes, depth) in [(0, 100, 0), (10, 1, 0), (10, 100, MAX_DEPTH + 1)] {
            let mut scan = Scan {
                entries,
                bytes,
                cancelled: &AtomicBool::new(false),
                index: FileIndex::default(),
            };
            assert_eq!(
                scan.visit(&w.root, Path::new(""), depth),
                Err(ScanError::Limit)
            );
        }
    }

    fn next(w: &Watcher) -> Arc<FileIndex> {
        w.updates()
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap()
    }
    #[test]
    fn busy_directory_reports_error_without_publishing_false_removals() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        let root = tempfile::tempdir().unwrap();
        let sub = root.path().join("src");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("app.ts"), "source").unwrap();
        let workspace = Arc::new(WorkspaceFiles::open(root.path()).unwrap());
        let watcher = workspace.watch_files(Duration::from_millis(200)).unwrap();
        let initial = next(&watcher);
        let guard = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&sub)
            .unwrap();
        let update = watcher
            .updates()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(matches!(update, Err(ScanError::Workspace(Error::Busy))));
        drop(guard);
        let recovered = next(&watcher);
        assert!(recovered.changes_since(&initial).is_empty());
        assert_eq!(recovered.paths().len(), 1);
    }

    #[test]
    fn watcher_reports_external_edits_and_recovers_from_backpressure() {
        let root = tempfile::tempdir().unwrap();
        let p = root.path().join("test.ts");
        let w = Arc::new(WorkspaceFiles::open(root.path()).unwrap());
        let watcher = w.watch_files(Duration::from_millis(100)).unwrap();
        let initial = next(&watcher);
        fs::write(&p, "abc").unwrap();
        let added = next(&watcher);
        let path = Path::new("test.ts");
        assert_eq!(added.changes_since(&initial), [Change::Added(path)]);
        fs::write(&p, "longer").unwrap();
        let edited = next(&watcher);
        assert_eq!(edited.changes_since(&added), [Change::Modified(path)]);
        fs::write(&p, "pending").unwrap();
        thread::sleep(Duration::from_millis(250));
        fs::write(&p, "final value").unwrap();
        thread::sleep(Duration::from_millis(250));
        let mut latest = next(&watcher);
        if latest.version(path).unwrap().size != 11 {
            latest = next(&watcher);
        }
        assert_eq!(latest.version(path).unwrap().size, 11);
        watcher.cancel();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !watcher.is_finished() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
    }
}
