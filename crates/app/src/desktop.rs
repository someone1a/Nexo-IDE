//! Desktop composition over the same confined file service used by the core.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use nexo_contracts::explorer::{
    ExplorerMutation, ExplorerMutationError, ExplorerMutationResult, ExplorerMutations,
    ExplorerTarget, PathContext, PathSuggestion,
};
use nexo_contracts::recent::RecentWorkspaceService;
use nexo_contracts::{ServiceError, WorkspaceId};
use nexo_settings::recent::RecentWorkspaces;
use nexo_settings::{Preferences, Session, State};
use nexo_ui::explorer::{
    OpenedWorkspaceFile, SaveFailure, SaveOutcome, WorkspaceBackend, WorkspaceEntry,
    WorkspaceEntryKind, WorkspaceTreeUpdate, WorkspaceTreeWatch, next_workspace_id,
};
use nexo_ui::live_server_ui::{LivePreviewBackend, LivePreviewHandle};
use nexo_ui::search::{
    GlobalSearchError, GlobalSearchHit, GlobalSearchRequest, GlobalSearchSummary,
    WorkspaceSearchBackend, send_hit_cancellable,
};
use nexo_workspace::index::FileIndex;
use nexo_workspace::live::LiveServer;
use nexo_workspace::search::{SearchError, SearchQuery};
use nexo_workspace::{EntryKind, WorkspaceFiles, is_explorer_recovery_name};

pub struct DesktopWorkspace {
    id: WorkspaceId,
    files: Arc<WorkspaceFiles>,
    path_index: Arc<RwLock<Option<Arc<FileIndex>>>>,
    name: String,
    state_path: PathBuf,
}

pub struct DesktopSession {
    pub preferences: Preferences,
    pub tabs: Vec<OpenedWorkspaceFile>,
    pub active_tab: Option<usize>,
    pub skipped: Vec<PathBuf>,
    pub diagnostic: Option<io::Error>,
}

pub struct DesktopRecentWorkspaces(RecentWorkspaces);

impl DesktopRecentWorkspaces {
    pub fn new(state_dir: PathBuf) -> Self {
        Self(RecentWorkspaces::new(state_dir))
    }

    /// Call off the GUI thread once the workspace has been accepted.
    pub fn record_accepted(&self, root: &Path) -> io::Result<()> {
        self.0.record_opened(root)?;
        Ok(())
    }
}

impl RecentWorkspaceService for DesktopRecentWorkspaces {
    fn list(&self) -> io::Result<Vec<PathBuf>> {
        self.0.list()
    }

    fn forget(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        self.0.forget(path)
    }
}

impl DesktopWorkspace {
    /// Open from an application worker or before initializing the graphical loop.
    pub fn open(root: &Path, state_path: PathBuf) -> Result<Self, ServiceError> {
        let files = WorkspaceFiles::open(root)?;
        let name = root
            .file_name()
            .unwrap_or(root.as_os_str())
            .to_string_lossy()
            .into_owned();
        Ok(Self {
            id: next_workspace_id(),
            files: Arc::new(files),
            path_index: Arc::default(),
            name,
            state_path,
        })
    }

    /// Start on a worker. Accept the returned server only if its workspace is still active.
    /// Stop it on a worker to wait for port release, or drop it to cancel without waiting.
    pub fn start_live_preview(&self, port: u16) -> io::Result<(WorkspaceId, LiveServer)> {
        self.files
            .start_preview(port)
            .map(|server| (self.id, server))
    }

    /// Read persisted state before launch or from a worker.
    pub fn restore(&self) -> DesktopSession {
        let restored = crate::restore_session(&self.files, &self.state_path);
        DesktopSession {
            preferences: restored.preferences,
            active_tab: restored.restored.active_tab,
            skipped: restored.restored.skipped,
            diagnostic: restored.diagnostic,
            tabs: restored
                .restored
                .tabs
                .into_iter()
                .map(|(relative_path, file)| OpenedWorkspaceFile {
                    relative_path,
                    text: file.text().to_owned(),
                })
                .collect(),
        }
    }

    /// Persist metadata from a worker. The app selects the state file per workspace.
    pub fn persist(&self, preferences: Preferences, session: Session) -> io::Result<()> {
        nexo_settings::save(
            &self.state_path,
            &State {
                preferences,
                session,
            },
        )
    }
}

struct DesktopLivePreview(LiveServer);

impl LivePreviewHandle for DesktopLivePreview {
    fn port(&self) -> u16 {
        self.0.port()
    }

    fn url(&self) -> &str {
        self.0.url()
    }

    fn running(&self) -> bool {
        self.0.running()
    }

    fn cancel(&self) {
        self.0.cancel();
    }

    fn stop(self: Box<Self>) -> io::Result<()> {
        let Self(server) = *self;
        server.stop()
    }
}

impl LivePreviewBackend for DesktopWorkspace {
    fn start_live_preview(
        &self,
        port: u16,
    ) -> io::Result<(WorkspaceId, Box<dyn LivePreviewHandle>)> {
        let (workspace, server) = DesktopWorkspace::start_live_preview(self, port)?;
        Ok((workspace, Box::new(DesktopLivePreview(server))))
    }
}

impl WorkspaceBackend for DesktopWorkspace {
    fn live_preview_backend(&self) -> Option<&dyn LivePreviewBackend> {
        Some(self)
    }

    fn workspace_id(&self) -> WorkspaceId {
        self.id
    }

    fn workspace_name(&self) -> &str {
        &self.name
    }

    fn entries(&self, relative: &Path) -> Result<Vec<WorkspaceEntry>, ServiceError> {
        Ok(self
            .files
            .entries(relative)?
            .into_iter()
            .filter_map(|entry| {
                // The UI contract uses UTF-8 names. Do not replace bytes with a name
                // that could refer to a different file.
                let name = entry.name.into_string().ok()?;
                if name.to_ascii_lowercase().starts_with(".nexo-save-removed-") {
                    return None;
                }
                let kind = match entry.kind {
                    EntryKind::Directory => WorkspaceEntryKind::Directory,
                    EntryKind::File => WorkspaceEntryKind::File,
                    EntryKind::Symlink => WorkspaceEntryKind::Symlink,
                    EntryKind::Other => return None,
                };
                Some(WorkspaceEntry { name, kind })
            })
            .collect())
    }

    fn read(&self, relative: &Path) -> Result<OpenedWorkspaceFile, ServiceError> {
        let file = self.files.read(relative)?;
        if verify_exact_effective_path(&self.files, relative).is_err() {
            return Err(ServiceError::ExternalModification);
        }
        Ok(OpenedWorkspaceFile {
            relative_path: relative.to_owned(),
            text: file.text().to_owned(),
        })
    }

    fn save(
        &self,
        relative: &Path,
        expected_baseline: &str,
        text: String,
    ) -> Result<SaveOutcome, SaveFailure> {
        let failure = |cause| SaveFailure {
            cause,
            recovery: None,
        };
        if relative.iter().any(is_explorer_recovery_name) {
            return Err(failure(ServiceError::Io(io::ErrorKind::PermissionDenied)));
        }
        let mut file = self.files.read(relative).map_err(|error| match error {
            ServiceError::NotFound
            | ServiceError::UnsupportedContent
            | ServiceError::ResourceLimit => failure(ServiceError::ExternalModification),
            other => failure(other),
        })?;
        if verify_exact_effective_path(&self.files, relative).is_err() {
            return Err(failure(ServiceError::ExternalModification));
        }
        if file.text() != expected_baseline {
            return Err(failure(ServiceError::ExternalModification));
        }
        let recovery = file.save(text).map_err(|error| SaveFailure {
            cause: error.cause,
            recovery: error.recovery,
        })?;
        Ok(SaveOutcome {
            relative_path: relative.to_owned(),
            saved_text: file.text().to_owned(),
            recovery,
        })
    }

    fn explorer_mutations(&self) -> Option<&dyn ExplorerMutations> {
        Some(self)
    }

    fn search_backend(&self) -> Option<&dyn WorkspaceSearchBackend> {
        Some(self)
    }

    fn watch_tree(&self) -> Option<WorkspaceTreeWatch> {
        use std::{collections::BTreeSet, time::Duration};

        let watcher = self.files.watch_files(Duration::from_millis(400)).ok()?;
        let path_index = self.path_index.clone();
        let mut previous: Option<Arc<FileIndex>> = None;
        Some(Box::new(move || {
            let next = watcher.updates().try_recv().ok()?.ok()?;
            let mut files_changed = true;
            let changed_parents = previous.as_ref().map(|old| {
                let mut parents = BTreeSet::new();
                let mut record = |path: &Path| {
                    if let Some(parent) = path.parent()
                        && (parent.as_os_str().is_empty() || next.directories().contains(parent))
                    {
                        parents.insert(parent.to_owned());
                    }
                };
                files_changed = !old.paths().eq(next.paths());
                if files_changed {
                    for path in old.paths().filter(|p| next.version(p).is_none()) {
                        record(path);
                    }
                    for path in next.paths().filter(|p| old.version(p).is_none()) {
                        record(path);
                    }
                }
                for path in old.directories().symmetric_difference(next.directories()) {
                    record(path);
                }
                parents
            });
            let quick_open_files = files_changed.then(|| {
                next.paths()
                    .filter(|p| p.to_str().is_some())
                    .take(4096)
                    .map(Path::to_owned)
                    .collect()
            });
            if let Ok(mut index) = path_index.write() {
                *index = Some(next.clone());
            }
            previous = Some(next);
            if quick_open_files.is_none()
                && changed_parents.as_ref().is_some_and(BTreeSet::is_empty)
            {
                return None;
            }
            Some(WorkspaceTreeUpdate {
                changed_parents,
                quick_open_files,
            })
        }))
    }

    fn complete_path(
        &self,
        document: &Path,
        prefix: &str,
        context: PathContext,
    ) -> Option<Vec<PathSuggestion>> {
        let index = self.path_index.read().ok()?.clone()?;
        Some(index.complete_path(document, prefix, context))
    }
}

impl WorkspaceSearchBackend for DesktopWorkspace {
    fn search_global(
        &self,
        request: &GlobalSearchRequest,
        cancelled: &std::sync::atomic::AtomicBool,
        sender: &std::sync::mpsc::SyncSender<GlobalSearchHit>,
    ) -> Result<GlobalSearchSummary, GlobalSearchError> {
        let excludes: Vec<_> = request.excludes.iter().map(String::as_str).collect();
        let result = SearchQuery::compile(
            &request.pattern,
            request.regex,
            request.case_sensitive,
            &excludes,
        )
        .and_then(|query| {
            let mut previous = PathBuf::new();
            let mut snapshot: std::sync::Arc<str> = "".into();
            query.visit_global(&self.files, cancelled, |path, bytes, text| {
                if previous != path {
                    previous = path.to_owned();
                    snapshot = text.into();
                }
                send_hit_cancellable(
                    sender,
                    GlobalSearchHit {
                        path: path.to_owned(),
                        bytes,
                        snapshot: Some(snapshot.clone()),
                    },
                    cancelled,
                )
                .map_err(|_| SearchError::Cancelled)
            })
        });
        result
            .map(|summary| GlobalSearchSummary {
                hits: summary.hits,
                skipped: summary.skipped,
                truncated: summary.truncated,
            })
            .map_err(|error| match error {
                SearchError::InvalidPattern => {
                    GlobalSearchError::InvalidPattern(request.pattern.clone())
                }
                SearchError::InvalidExclusion => {
                    GlobalSearchError::InvalidExclusion(request.excludes.join(", "))
                }
                SearchError::Cancelled => GlobalSearchError::Cancelled,
                SearchError::Workspace(error) => GlobalSearchError::Workspace(error),
            })
    }
}

fn verify_exact_effective_path(
    files: &WorkspaceFiles,
    path: &Path,
) -> Result<(), ExplorerMutationError> {
    let mut dir = PathBuf::new();
    for comp in path.components() {
        let std::path::Component::Normal(name) = comp else {
            return Err(ExplorerMutationError::OutsideWorkspace);
        };
        let entries = files.entries(&dir).map_err(|err| match err {
            ServiceError::NotFound => ExplorerMutationError::NotFound,
            ServiceError::OutsideWorkspace => ExplorerMutationError::OutsideWorkspace,
            ServiceError::Io(kind) => ExplorerMutationError::Io(kind),
            _ => ExplorerMutationError::Conflict,
        })?;
        if !entries.iter().any(|e| e.name == name) {
            return Err(ExplorerMutationError::Conflict);
        }
        dir.push(name);
    }
    Ok(())
}

impl ExplorerMutations for DesktopWorkspace {
    fn inspect_create_parent(
        &self,
        workspace: WorkspaceId,
        path: &Path,
    ) -> Result<nexo_contracts::explorer::ExplorerDirectoryIdentity, ExplorerMutationError> {
        if workspace != self.id {
            return Err(ExplorerMutationError::WrongWorkspace);
        }
        self.files.inspect_explorer_parent(path)
    }

    fn inspect_explorer_target(
        &self,
        workspace: WorkspaceId,
        path: &Path,
    ) -> Result<ExplorerTarget, ExplorerMutationError> {
        if workspace != self.id {
            return Err(ExplorerMutationError::WrongWorkspace);
        }
        let (kind, stamp, parent_identity) = self.files.inspect_anchored_explorer_entry(path)?;
        Ok(ExplorerTarget {
            workspace,
            path: path.to_owned(),
            kind,
            stamp,
            parent_identity,
        })
    }

    fn mutate_explorer(
        &self,
        workspace: WorkspaceId,
        operation: ExplorerMutation,
    ) -> Result<ExplorerMutationResult, ExplorerMutationError> {
        if workspace != self.id
            || match &operation {
                ExplorerMutation::Create { .. } => false,
                ExplorerMutation::Rename { target, .. } | ExplorerMutation::Remove { target } => {
                    target.workspace != self.id
                }
            }
        {
            return Err(ExplorerMutationError::WrongWorkspace);
        }
        let parent_identity = match &operation {
            ExplorerMutation::Create {
                parent_identity, ..
            } => *parent_identity,
            ExplorerMutation::Rename { target, .. } | ExplorerMutation::Remove { target } => {
                target.parent_identity
            }
        };
        let change = self
            .files
            .mutate_anchored_explorer_entry(operation, parent_identity)?;
        Ok(ExplorerMutationResult { workspace, change })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn desktop_live_preview_is_bound_to_the_workspace() {
        use super::*;
        use std::{
            fs,
            io::{Read, Write},
            net::{Ipv4Addr, TcpStream},
            time::Duration,
        };

        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        fs::write(first.path().join("index.html"), "first workspace").unwrap();
        fs::write(second.path().join("index.html"), "second workspace").unwrap();
        let first = DesktopWorkspace::open(first.path(), first.path().join("state.json")).unwrap();
        let second =
            DesktopWorkspace::open(second.path(), second.path().join("state.json")).unwrap();
        let (owner, preview) = first
            .live_preview_backend()
            .unwrap()
            .start_live_preview(0)
            .unwrap();
        assert_eq!(owner, first.workspace_id());
        assert_ne!(owner, second.workspace_id());
        let port = preview.port();
        let host = format!("127.0.0.1:{port}");
        let base = format!("http://{host}");
        let target = preview.url().strip_prefix(&base).unwrap();
        let mut request = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        request
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(request, "GET {target} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut response = String::new();
        request.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(
            response
                .split_once("\r\n\r\n")
                .unwrap()
                .1
                .starts_with("first workspace")
        );
        assert!(
            matches!(second.live_preview_backend().unwrap().start_live_preview(port), Err(error) if error.kind() == io::ErrorKind::AddrInUse)
        );
        preview.stop().unwrap();
        let (owner, replacement) = second
            .live_preview_backend()
            .unwrap()
            .start_live_preview(port)
            .unwrap();
        assert_eq!(owner, second.workspace_id());
        replacement.stop().unwrap();
    }

    #[test]
    fn workspace_watch_reports_external_empty_folder_and_generated_file() {
        use std::{
            fs, thread,
            time::{Duration, Instant},
        };

        let root = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("src/views")).unwrap();
        let backend = DesktopWorkspace::open(root.path(), state.path().into()).unwrap();
        let suggest = || {
            backend.complete_path(
                Path::new("src/app.ts"),
                "./views/download/d",
                PathContext::TypeScriptImport,
            )
        };
        assert!(suggest().is_none());
        let mut watch = backend.watch_tree().unwrap();
        let mut next = || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(update) = watch() {
                    return update;
                }
                assert!(Instant::now() < deadline, "missing workspace update");
                thread::sleep(Duration::from_millis(20));
            }
        };
        assert!(next().changed_parents.is_none());
        assert_eq!(suggest(), Some(Vec::new()));

        let views = Path::new("src/views");
        let component = views.join("download");
        fs::create_dir(root.path().join(&component)).unwrap();
        let folder = next();
        assert_eq!(
            folder
                .changed_parents
                .unwrap()
                .into_iter()
                .collect::<Vec<_>>(),
            [views]
        );
        assert!(folder.quick_open_files.is_none());

        let css = component.join("download.css");
        let ts = component.join("download.ts");
        fs::write(root.path().join(&css), ".download {}").unwrap();
        fs::write(root.path().join(&ts), "export class Download {}").unwrap();
        let files = next();
        assert!(files.changed_parents.unwrap().contains(&component));
        let quick_open = files.quick_open_files.unwrap();
        if !quick_open.contains(&ts) {
            // Enumeration can observe the first write before the second.
            assert_eq!(quick_open, [css.clone()]);
            assert_eq!(next().quick_open_files.unwrap(), [css, ts]);
        } else {
            assert_eq!(quick_open, [css, ts]);
        }
        assert_eq!(
            suggest().unwrap(),
            [PathSuggestion {
                insert: "./views/download/download".into(),
                is_directory: false,
            }]
        );
        let another_workspace = tempfile::tempdir().unwrap();
        let reopened =
            DesktopWorkspace::open(another_workspace.path(), state.path().into()).unwrap();
        assert!(
            reopened
                .complete_path(
                    Path::new("src/app.ts"),
                    "./views/",
                    PathContext::TypeScriptImport
                )
                .is_none()
        );
    }

    #[test]
    fn desktop_regex_keeps_the_matched_snapshot_through_preview() {
        use nexo_contracts::Revision;
        use nexo_ui::search::{
            OpenDocumentSnapshot, SearchState, SearchWorkerEvent, apply_disk_replacements,
            run_search_worker,
        };
        use std::sync::{Arc, atomic::AtomicBool, mpsc};

        let root = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let dirty = PathBuf::from("dirty.ts");
        let disk = PathBuf::from("disk.ts");
        let original = "pad\r\ncafé42\r\n";
        std::fs::write(root.path().join(&disk), original).unwrap();
        std::fs::write(root.path().join(&dirty), "café43").unwrap();
        std::fs::write(root.path().join("ignored.ts"), "café44").unwrap();
        let backend = Arc::new(DesktopWorkspace::open(root.path(), state.path().into()).unwrap());
        let request = GlobalSearchRequest {
            pattern: "^café[0-9]+".into(),
            regex: true,
            case_sensitive: true,
            excludes: vec!["ignored.ts".into()],
        };
        let (tx, rx) = mpsc::sync_channel(8);
        run_search_worker(
            backend.clone(),
            request,
            vec![OpenDocumentSnapshot {
                path: dirty,
                revision: Revision(9),
                read_only: false,
                text: "xxxxx43".into(),
            }],
            Arc::new(AtomicBool::new(false)),
            tx,
        );
        let mut search = SearchState::new();
        let ws = (backend.workspace_id(), 1);
        let (seq, _) =
            search.begin_search(ws, "^café[0-9]+".into(), "ignored.ts".into(), true, true);
        for event in rx {
            match event {
                SearchWorkerEvent::Batch(batch) => assert!(search.accept_batch(ws, seq, batch)),
                SearchWorkerEvent::Finished(summary) => {
                    assert_eq!((summary.hits, summary.skipped), (1, 1));
                    assert!(search.finish_search(ws, seq, summary));
                }
                SearchWorkerEvent::Error(error) => panic!("{error:?}"),
            }
        }
        assert_eq!(search.groups[0].path, disk);
        assert_eq!(search.groups[0].hits[0].match_text, "café42");
        let preview = search
            .build_preview("replacement".into(), |_| None)
            .unwrap();

        // Same bytes at the same offset, but no longer at the start of a line.
        let changed = "pad  café42\r\n";
        std::fs::write(root.path().join(&disk), changed).unwrap();
        let outcome = apply_disk_replacements(backend.as_ref(), &preview.files);
        assert_eq!((outcome.applied_hits, outcome.skipped_stale), (0, 1));
        assert_eq!(
            std::fs::read_to_string(root.path().join(&disk)).unwrap(),
            changed
        );

        std::fs::write(root.path().join(&disk), original).unwrap();
        let outcome = apply_disk_replacements(backend.as_ref(), &preview.files);
        assert_eq!(outcome.applied_hits, 1);
        assert_eq!(
            std::fs::read_to_string(root.path().join(&disk)).unwrap(),
            "pad\r\nreplacement\r\n"
        );
        let (tx, _rx) = mpsc::sync_channel(1);
        let invalid = GlobalSearchRequest {
            pattern: "(".into(),
            regex: true,
            case_sensitive: true,
            excludes: vec![],
        };
        assert!(matches!(
            backend.search_global(&invalid, &AtomicBool::new(false), &tx),
            Err(GlobalSearchError::InvalidPattern(_))
        ));
    }

    use super::*;
    use nexo_contracts::explorer::{ExplorerChange, ExplorerEntryKind as Kind};
    use nexo_contracts::{Edit, TextRange};
    use nexo_editor_core::{DocumentBuffer, EditHistory};
    use std::fs;
    use std::sync::Arc;

    #[test]
    fn explorer_creates_renames_and_removes_entries_without_losing_contents() {
        let root = tempfile::tempdir().unwrap();
        let backend = DesktopWorkspace::open(root.path(), root.path().join("state.json")).unwrap();
        let id = backend.workspace_id();
        let create = |parent: &str, name: &str, kind| ExplorerMutation::Create {
            parent: parent.into(),
            parent_identity: backend
                .inspect_create_parent(id, Path::new(parent))
                .unwrap(),
            name: name.into(),
            kind,
        };
        let inspect = |path: &str| {
            backend
                .inspect_explorer_target(id, Path::new(path))
                .unwrap()
        };

        backend
            .mutate_explorer(id, create("", "src", Kind::Directory))
            .unwrap();
        backend
            .mutate_explorer(id, create("src", "main.rs", Kind::File))
            .unwrap();
        assert_eq!(fs::read(root.path().join("src/main.rs")).unwrap(), b"");
        fs::write(root.path().join("src/main.rs"), "fn main() {}").unwrap();
        assert_eq!(
            backend.mutate_explorer(id, create("src", "main.rs", Kind::File)),
            Err(ExplorerMutationError::AlreadyExists)
        );
        assert_eq!(
            backend.mutate_explorer(id, create("", "SRC", Kind::Directory)),
            Err(ExplorerMutationError::AlreadyExists)
        );
        backend
            .mutate_explorer(
                id,
                ExplorerMutation::Rename {
                    target: inspect("src/main.rs"),
                    name: "Main.rs".into(),
                },
            )
            .unwrap();
        assert_eq!(
            backend.entries(Path::new("src")).unwrap()[0].name,
            "Main.rs"
        );
        backend
            .mutate_explorer(
                id,
                ExplorerMutation::Rename {
                    target: inspect("src"),
                    name: "SRC".into(),
                },
            )
            .unwrap();
        assert_eq!(backend.entries(Path::new("")).unwrap()[0].name, "SRC");
        assert_eq!(
            backend.read(Path::new("SRC/Main.rs")).unwrap().text,
            "fn main() {}"
        );
        let ExplorerChange::Removed { recovery, .. } = backend
            .mutate_explorer(
                id,
                ExplorerMutation::Remove {
                    target: inspect("SRC"),
                },
            )
            .unwrap()
            .change
        else {
            panic!("expected directory removal")
        };
        assert!(!root.path().join("SRC").exists());
        assert!(backend.entries(Path::new("")).unwrap().is_empty());
        assert_eq!(
            fs::read_to_string(root.path().join(&recovery).join("Main.rs")).unwrap(),
            "fn main() {}"
        );
        assert_eq!(
            backend.inspect_explorer_target(id, &recovery),
            Err(ExplorerMutationError::ProtectedPath)
        );

        backend
            .mutate_explorer(id, create("", "single.txt", Kind::File))
            .unwrap();
        let ExplorerChange::Removed { recovery, .. } = backend
            .mutate_explorer(
                id,
                ExplorerMutation::Remove {
                    target: inspect("single.txt"),
                },
            )
            .unwrap()
            .change
        else {
            panic!("expected file removal")
        };
        assert!(!root.path().join("single.txt").exists());
        assert!(root.path().join(recovery).is_file());
        assert!(backend.entries(Path::new("")).unwrap().is_empty());
    }

    #[test]
    fn explorer_rejects_stale_targets_wrong_workspaces_occupied_names_and_active_writers() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let other = root.path().join("other");
        fs::write(&source, "old").unwrap();
        let backend = DesktopWorkspace::open(root.path(), root.path().join("state.json")).unwrap();
        let id = backend.workspace_id();
        let inspect = || {
            backend
                .inspect_explorer_target(id, Path::new("source"))
                .unwrap()
        };
        let rename = |target| ExplorerMutation::Rename {
            target,
            name: "other".into(),
        };
        assert_eq!(
            backend.mutate_explorer(next_workspace_id(), rename(inspect())),
            Err(ExplorerMutationError::WrongWorkspace)
        );
        let prepared = inspect();
        fs::write(&other, "competitor").unwrap();
        assert_eq!(
            backend.mutate_explorer(id, rename(prepared)),
            Err(ExplorerMutationError::AlreadyExists)
        );
        assert_eq!(fs::read_to_string(&other).unwrap(), "competitor");
        let prepared = inspect();
        let writer = fs::OpenOptions::new().write(true).open(&source).unwrap();
        assert_eq!(
            backend.mutate_explorer(id, ExplorerMutation::Remove { target: prepared }),
            Err(ExplorerMutationError::Busy)
        );
        drop(writer);
        let prepared = inspect();
        fs::rename(&source, root.path().join("old-source")).unwrap();
        fs::write(&source, "old").unwrap();
        assert_eq!(
            backend.mutate_explorer(id, ExplorerMutation::Remove { target: prepared }),
            Err(ExplorerMutationError::Conflict)
        );
        let prepared = inspect();
        backend
            .save(Path::new("source"), "old", "saved".into())
            .unwrap();
        assert_eq!(
            backend.mutate_explorer(id, ExplorerMutation::Remove { target: prepared }),
            Err(ExplorerMutationError::Conflict)
        );
        assert_eq!(fs::read_to_string(&source).unwrap(), "saved");
    }

    #[test]
    fn explorer_rejects_windows_aliases_and_paths_outside_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let backend = DesktopWorkspace::open(root.path(), root.path().join("state.json")).unwrap();
        let id = backend.workspace_id();
        let create = |parent: &Path, name: &str| {
            let parent_identity = backend.inspect_create_parent(id, parent)?;
            backend.mutate_explorer(
                id,
                ExplorerMutation::Create {
                    parent: parent.to_owned(),
                    parent_identity,
                    name: name.into(),
                    kind: Kind::File,
                },
            )
        };
        for invalid in [
            "",
            ".",
            "..",
            "NUL.txt",
            "CONIN$",
            "LPT².log",
            "file:ads",
            "a/b",
            "a\\b",
            "a.",
            "a ",
        ] {
            assert_eq!(
                create(Path::new(""), invalid),
                Err(ExplorerMutationError::InvalidName),
                "{invalid}"
            );
        }
        assert_eq!(
            create(Path::new(""), ".NEXO-SAVE-123"),
            Err(ExplorerMutationError::ProtectedPath)
        );
        assert_eq!(
            create(Path::new(".."), "escape"),
            Err(ExplorerMutationError::OutsideWorkspace)
        );
        assert_eq!(
            create(outside.path(), "escape"),
            Err(ExplorerMutationError::OutsideWorkspace)
        );
        let junction = root.path().join("junction");
        let status = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg("New-Item -ItemType Junction -Path $env:NEXO_TEST_LINK -Target $env:NEXO_TEST_TARGET -ErrorAction Stop | Out-Null")
            .env("NEXO_TEST_LINK", &junction)
            .env("NEXO_TEST_TARGET", outside.path())
            .status().unwrap();
        assert!(status.success());
        assert_eq!(
            create(Path::new("junction"), "escape"),
            Err(ExplorerMutationError::OutsideWorkspace)
        );
        assert_eq!(
            backend.inspect_explorer_target(id, Path::new("junction")),
            Err(ExplorerMutationError::OutsideWorkspace)
        );
        fs::remove_dir(junction).unwrap();
        assert!(!outside.path().join("escape").exists());
    }

    #[test]
    fn worker_opens_real_file_saves_edit_and_preserves_external_change() {
        let root = tempfile::tempdir().unwrap();
        let relative = Path::new("file.txt");
        let path = root.path().join(relative);
        fs::write(&path, "base").unwrap();
        let backend = Arc::new(
            DesktopWorkspace::open(root.path(), root.path().join("session.json")).unwrap(),
        );
        assert_eq!(backend.entries(Path::new("")).unwrap()[0].name, "file.txt");

        let worker = Arc::clone(&backend);
        let outcome = std::thread::spawn(move || {
            let opened = worker.read(relative).unwrap();
            let mut history = EditHistory::new(DocumentBuffer::new(&opened.text));
            history
                .apply_transaction(
                    history.revision(),
                    &[Edit {
                        range: TextRange(0..4),
                        replacement: "é\r\n🚀".into(),
                    }],
                )
                .unwrap();
            let mut bytes = Vec::new();
            history.buffer().write_to(&mut bytes).unwrap();
            worker
                .save(relative, &opened.text, String::from_utf8(bytes).unwrap())
                .unwrap()
        })
        .join()
        .unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "é\r\n🚀");
        assert_eq!(backend.read(&outcome.recovery).unwrap().text, "base");
        assert!(
            backend
                .save(&outcome.recovery, "base", "changed".into())
                .is_err()
        );
        fs::write(&path, "external").unwrap();
        let failure = backend
            .save(relative, &outcome.saved_text, "new edit".into())
            .unwrap_err();
        assert_eq!(failure.cause, ServiceError::ExternalModification);
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
    }

    #[test]
    fn reopened_workspace_restores_preferences_and_real_tabs() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("file.txt"), "real text").unwrap();
        let state = root.path().join("session/state.json");
        let preferences = Preferences {
            theme: Some("nexo-daylight".into()),
        };
        DesktopWorkspace::open(root.path(), state.clone())
            .unwrap()
            .persist(
                preferences.clone(),
                Session {
                    tabs: vec!["missing".into(), "file.txt".into()],
                    active_tab: Some(1),
                },
            )
            .unwrap();
        let restored = DesktopWorkspace::open(root.path(), state)
            .unwrap()
            .restore();
        assert_eq!(restored.preferences, preferences);
        assert_eq!(restored.active_tab, Some(0));
        assert_eq!(restored.tabs[0].text, "real text");
        assert_eq!(restored.skipped, [PathBuf::from("missing")]);
        assert!(restored.diagnostic.is_none());
    }
}

/// Compose a production launch. Folder selection and state persistence callbacks
/// run on the workers owned by the shell; initial restoration precedes GPUI.
pub fn production_config(
    initial_root: Option<&Path>,
    state_dir: PathBuf,
    options: nexo_ui::gpui_shell::ShellOptions,
) -> nexo_ui::gpui_shell::ShellLaunchConfig {
    use nexo_ui::gpui_shell::ShellLaunchConfig;
    use std::sync::Arc;

    let mut config = ShellLaunchConfig::production(options);
    #[cfg(feature = "terminal-candidate")]
    {
        config.terminal = Some(Arc::new(nexo_terminal::DesktopTerminal::new()));
    }
    config.formatter = Some(Arc::new(
        nexo_formatter::approval::LocalFormatterService::new(
            state_dir.join("formatter-runtime"),
            state_dir.join("formatter-approvals"),
        ),
    ));
    let recent = Arc::new(DesktopRecentWorkspaces::new(state_dir.clone()));
    config.recent_workspaces = Some(recent.clone());
    config.on_workspace_accepted = Some(recent_workspace_recorder(recent.clone()));
    if let Some(root) = initial_root {
        match load_workspace(root, &state_dir) {
            Ok((canonical_root, initial)) => {
                config.terminal_root = Some(canonical_root.clone());
                config.initial_backend = Some(initial.backend);
                config.initial_state = initial.restored;
                config.on_persist_state = initial.on_persist_state;
                if let Err(error) = recent.record_accepted(&canonical_root) {
                    eprintln!("No se pudo registrar el workspace reciente: {error}");
                }
            }
            Err(error) => config.empty_workspace_notice = Some(error),
        }
    }
    config.open_workspace = Some(Arc::new(move |root: &Path| {
        load_workspace(root, &state_dir).map(|(_, loaded)| loaded)
    }));
    config
}

fn recent_workspace_recorder(
    service: std::sync::Arc<DesktopRecentWorkspaces>,
) -> nexo_ui::gpui_shell::WorkspaceAcceptedCallback {
    use std::sync::{Arc, OnceLock, mpsc};

    let sender = OnceLock::new();
    Arc::new(move |root| {
        let sender = sender.get_or_init(|| {
            let (sender, receiver) = mpsc::sync_channel::<PathBuf>(32);
            let service = Arc::clone(&service);
            std::thread::Builder::new()
                .name("nexo-recent-workspaces".into())
                .spawn(move || {
                    for root in receiver {
                        if let Err(error) = service.record_accepted(&root) {
                            eprintln!("No se pudo registrar el workspace reciente: {error}");
                        }
                    }
                })
                .map(|_| sender)
        });
        if !sender
            .as_ref()
            .is_ok_and(|sender| sender.try_send(root).is_ok())
        {
            eprintln!("El registro de workspaces recientes no pudo aceptar la solicitud.");
        }
    })
}
fn load_workspace(
    root: &Path,
    state_dir: &Path,
) -> Result<(PathBuf, nexo_ui::gpui_shell::LoadedWorkspaceLaunch), String> {
    use nexo_ui::gpui_shell::{LoadedWorkspaceLaunch, RestoredWorkspaceState, ShellPreferences};
    use sha2::{Digest, Sha256};
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Arc;

    let root = root
        .canonicalize()
        .map_err(|error| format!("No se pudo abrir {}: {error}", root.display()))?;
    // Use the full canonical Windows path, including any non-Unicode code units.
    let mut key = Sha256::new();
    for unit in root.as_os_str().encode_wide() {
        key.update(unit.to_le_bytes());
    }
    let state_path = state_dir.join(format!("{:x}.json", key.finalize()));
    let workspace = Arc::new(
        DesktopWorkspace::open(&root, state_path)
            .map_err(|error| format!("No se pudo abrir {}: {error:?}", root.display()))?,
    );
    let restored = workspace.restore();
    let writer = Arc::clone(&workspace);
    let loaded = LoadedWorkspaceLaunch {
        canonical_root: root.clone(),
        backend: workspace,
        restored: RestoredWorkspaceState {
            preferences: ShellPreferences {
                theme: restored.preferences.theme,
            },
            tabs: restored.tabs,
            active_tab: restored.active_tab,
            skipped: restored.skipped,
            diagnostic: restored.diagnostic.map(|error| error.to_string()),
        },
        on_persist_state: Some(Arc::new(move |snapshot| {
            if snapshot.workspace_id != writer.workspace_id() {
                return Err("La sesión no corresponde al workspace activo.".into());
            }
            writer
                .persist(
                    Preferences {
                        theme: snapshot.preferences.theme,
                    },
                    Session {
                        tabs: snapshot.session.tabs,
                        active_tab: snapshot.session.active_tab,
                    },
                )
                .map_err(|error| error.to_string())
        })),
    };
    Ok((root, loaded))
}

#[cfg(test)]
mod launch_tests {
    use super::*;
    use nexo_ui::gpui_shell::{
        ShellOptions, ShellPersistedState, ShellPreferences, ShellSessionSnapshot,
    };

    #[cfg(feature = "terminal-candidate")]
    #[test]
    #[ignore = "requires Windows PowerShell, npm.cmd and ng.cmd on PATH"]
    fn candidate_terminal_tools_and_interrupt() {
        use nexo_contracts::terminal::{
            TerminalKey, TerminalModifiers, TerminalShell, TerminalState,
        };
        use nexo_ui::terminal::TerminalManager;
        use std::time::{Duration, Instant};

        fn run(manager: &mut TerminalManager, cmd: &str, expected: &str) {
            manager.send_text(cmd).unwrap();
            manager
                .send_key(TerminalKey::Enter, TerminalModifiers::default())
                .unwrap();
            wait_for(manager, expected);
        }

        fn wait_for(manager: &mut TerminalManager, expected: &str) {
            let until = Instant::now() + Duration::from_secs(18);
            loop {
                manager.poll_and_refresh();
                if manager.active_visible_rows().0.iter().any(|row| {
                    row.cells
                        .iter()
                        .map(|cell| cell.text.as_str())
                        .collect::<String>()
                        .contains(expected)
                }) {
                    break;
                }
                assert!(
                    Instant::now() < until,
                    "missing {expected}: {:?}",
                    manager.active_session_state()
                );
                std::thread::sleep(Duration::from_millis(25));
            }
        }

        // Optional timing windows for an external sampler of the controller
        // test process. This is not a measurement of the GPUI window.
        fn sample(manager: &mut TerminalManager, phase: &str) {
            if std::env::var_os("NEXO_TEST_SAMPLE").is_none() {
                return;
            }
            println!("SAMPLE {phase}");
            let until = Instant::now() + Duration::from_secs(7);
            while Instant::now() < until {
                if manager.needs_event_pump() {
                    manager.poll_and_refresh();
                }
                std::thread::sleep(Duration::from_millis(24));
            }
        }

        let root = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let config = production_config(
            Some(root.path()),
            state.path().into(),
            ShellOptions::default(),
        );
        assert_eq!(
            config.terminal_root,
            Some(root.path().canonicalize().unwrap())
        );
        let service = config.terminal.unwrap();
        let mut manager = TerminalManager::new(Some(service.clone()), config.terminal_root);
        assert_eq!(manager.session_count(), 0);
        sample(&mut manager, "before");
        let id = manager.open_session(TerminalShell::PowerShell).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while service.state(id) != Ok(TerminalState::Running) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(25));
        }
        run(&mut manager, "'NEXO-' + 'READY'", "NEXO-READY");
        sample(&mut manager, "idle");
        run(
            &mut manager,
            "npm.cmd --version; if ($LASTEXITCODE -eq 0) { 'NEXO-' + 'NPM' }",
            "NEXO-NPM",
        );
        run(
            &mut manager,
            "$env:NG_CLI_ANALYTICS='false'; ng.cmd version; if ($LASTEXITCODE -eq 0) { 'NEXO-' + 'ANGULAR' }",
            "NEXO-ANGULAR",
        );
        run(
            &mut manager,
            "function prompt { 'BACK-' + 'HERE> ' }; 'NEXO-' + 'WAIT'; Start-Sleep 60",
            "NEXO-WAIT",
        );
        assert_eq!(
            manager.handle_ctrl_c(),
            nexo_ui::terminal::CtrlCOutcome::SentInterrupt
        );
        wait_for(&mut manager, "BACK-HERE>");
        run(&mut manager, "'NEXO-' + 'INTERRUPTED'", "NEXO-INTERRUPTED");
        manager.close_session(id).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while service.state(id) != Ok(TerminalState::Closed) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(25));
        }
        sample(&mut manager, "closed");
    }

    #[test]
    fn recent_recorder_records_only_accepted_candidates_in_order() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let config = production_config(None, state.path().into(), ShellOptions::default());
        let recent = config.recent_workspaces.unwrap();
        let open = config.open_workspace.unwrap();
        let accepted = config.on_workspace_accepted.unwrap();
        let first = open(first.path()).unwrap().canonical_root;
        let second = open(second.path()).unwrap().canonical_root;
        assert!(recent.list().unwrap().is_empty());
        accepted(first.clone());
        accepted(second.clone());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let entries = recent.list().unwrap();
            if entries.len() == 2 {
                assert_eq!(entries, [second, first]);
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "recents were not persisted"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    #[test]
    fn production_launch_is_empty_and_reopening_restores_real_files_with_new_identity() {
        let root = tempfile::tempdir().unwrap();
        let config_dir = tempfile::tempdir().unwrap();
        let recent = DesktopRecentWorkspaces::new(config_dir.path().into());
        std::fs::write(root.path().join("real.txt"), "disco").unwrap();
        let config = production_config(None, config_dir.path().into(), ShellOptions::default());
        assert!(config.initial_backend.is_none());
        assert!(config.formatter.is_some());
        assert!(!config_dir.path().join("formatter-runtime").exists());
        assert!(!config_dir.path().join("formatter-approvals").exists());
        let open = config.open_workspace.unwrap();
        let first = open(root.path()).unwrap();
        assert!(recent.list().unwrap().is_empty());
        let initial_id = first.backend.workspace_id();
        assert_ne!(initial_id, WorkspaceId(0));
        let persist = first.on_persist_state.unwrap();
        let mut snapshot = ShellPersistedState {
            workspace_id: WorkspaceId(0),
            preferences: ShellPreferences {
                theme: Some("nexo-daylight".into()),
            },
            session: ShellSessionSnapshot {
                tabs: vec!["real.txt".into()],
                active_tab: Some(0),
            },
        };
        assert!(persist(snapshot.clone()).is_err());
        snapshot.workspace_id = initial_id;
        persist(snapshot).unwrap();

        let config = production_config(
            Some(root.path()),
            config_dir.path().into(),
            ShellOptions::default(),
        );
        assert_ne!(config.initial_backend.unwrap().workspace_id(), initial_id);
        assert_eq!(config.initial_state.tabs[0].text, "disco");
        assert_eq!(config.initial_state.active_tab, Some(0));
        assert_eq!(
            recent.list().unwrap(),
            [root.path().canonicalize().unwrap()]
        );
        assert_eq!(
            config.initial_state.preferences.theme.as_deref(),
            Some("nexo-daylight")
        );
    }
}
