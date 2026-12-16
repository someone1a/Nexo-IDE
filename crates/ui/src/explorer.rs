//! Workspace file explorer state and non-blocking core storage boundary (`A-012`).
//!
//! Defines a `WorkspaceBackend` trait aligned with `nexo-workspace` (`C-012`) and
//! `nexo-contracts::ServiceError` (`C-002`) so disk operations execute off the GPUI render
//! thread, detect external modifications, expose `.nexo-save-*` recovery paths, and never
//! delete recoverable `.nexo-save-*` snapshots.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use nexo_contracts::explorer::{PathContext, PathSuggestion};
use nexo_contracts::{ServiceError, WorkspaceId};

use crate::tabs::TabManager;

pub const RECOVERY_DIR_PREFIX: &str = ".nexo-save-";
static NEXT_RECOVERY_SEQ: AtomicU64 = AtomicU64::new(1);
static NEXT_WORKSPACE_ID: AtomicU64 = AtomicU64::new(1);

/// Allocates a unique monotonic workspace identity for an opened workspace backend.
pub fn next_workspace_id() -> WorkspaceId {
    WorkspaceId(NEXT_WORKSPACE_ID.fetch_add(1, Ordering::Relaxed))
}

pub fn is_recovery_dir_name(name: &str) -> bool {
    name.starts_with(RECOVERY_DIR_PREFIX)
}

pub fn path_is_inside_recovery(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(s) => is_recovery_dir_name(&s.to_string_lossy()),
        _ => false,
    })
}

pub fn normalize_rel_display(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkspaceEntryKind {
    Directory,
    File,
    Symlink,
    Other,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceEntry {
    pub name: String,
    pub kind: WorkspaceEntryKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenedWorkspaceFile {
    pub relative_path: PathBuf,
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SaveOutcome {
    pub relative_path: PathBuf,
    pub saved_text: String,
    pub recovery: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SaveFailure {
    pub cause: ServiceError,
    pub recovery: Option<PathBuf>,
}

/// Core workspace storage boundary matching `nexo_workspace::WorkspaceFiles`.
pub struct WorkspaceTreeUpdate {
    /// None on the first scan, when previously loaded directories need reconciliation.
    pub changed_parents: Option<std::collections::BTreeSet<PathBuf>>,
    pub quick_open_files: Option<Vec<PathBuf>>,
}

pub type WorkspaceTreeWatch = Box<dyn FnMut() -> Option<WorkspaceTreeUpdate> + Send>;

pub trait WorkspaceBackend: Send + Sync {
    /// Returns a unique identity for this opened workspace instance so async UI
    /// operations discard stale responses after switching folders.
    fn workspace_id(&self) -> WorkspaceId {
        WorkspaceId(0)
    }

    fn workspace_name(&self) -> &str;
    fn entries(&self, relative: &Path) -> Result<Vec<WorkspaceEntry>, ServiceError>;
    fn read(&self, relative: &Path) -> Result<OpenedWorkspaceFile, ServiceError>;
    fn save(
        &self,
        relative: &Path,
        expected_baseline: &str,
        text: String,
    ) -> Result<SaveOutcome, SaveFailure>;

    /// Optional C-022-S01 explorer mutations backend.
    fn explorer_mutations(&self) -> Option<&dyn nexo_contracts::explorer::ExplorerMutations> {
        None
    }

    /// Optional C-021 global search backend (regex + workspace-confined disk traversal).
    fn search_backend(&self) -> Option<&dyn crate::search::WorkspaceSearchBackend> {
        None
    }

    /// Start and poll on a background worker. Drop cancels observation.
    fn watch_tree(&self) -> Option<WorkspaceTreeWatch> {
        None
    }

    /// Run on a worker. None means there is no usable index yet.
    fn complete_path(
        &self,
        _document: &Path,
        _prefix: &str,
        _context: PathContext,
    ) -> Option<Vec<PathSuggestion>> {
        None
    }

    /// Optional C-034 / C-034-S02 local static Live Server preview backend.
    fn live_preview_backend(&self) -> Option<&dyn crate::live_server_ui::LivePreviewBackend> {
        None
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryItem {
    pub dir_path: PathBuf,
    pub previous_path: PathBuf,
    pub has_previous: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExplorerRow {
    pub relative_path: PathBuf,
    pub name: String,
    pub depth: usize,
    pub kind: WorkspaceEntryKind,
    pub expanded: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ExplorerState {
    pub workspace_name: String,
    nodes_by_dir: BTreeMap<PathBuf, Vec<WorkspaceEntry>>,
    expanded_dirs: BTreeSet<PathBuf>,
    pub visible_rows: Vec<ExplorerRow>,
    pub selected_path: Option<PathBuf>,
    pub recovery_items: Vec<RecoveryItem>,
    pub show_recovery: bool,
    pub loading_dir: Option<PathBuf>,
    pub last_error: Option<String>,
    next_dir_seq: u64,
    dir_refresh_seq: BTreeMap<PathBuf, u64>,
}

impl ExplorerState {
    pub fn new(workspace_name: impl Into<String>) -> Self {
        let mut expanded_dirs = BTreeSet::new();
        expanded_dirs.insert(PathBuf::new());
        Self {
            workspace_name: workspace_name.into(),
            nodes_by_dir: BTreeMap::new(),
            expanded_dirs,
            visible_rows: Vec::new(),
            selected_path: None,
            recovery_items: Vec::new(),
            show_recovery: false,
            loading_dir: None,
            last_error: None,
            next_dir_seq: 0,
            dir_refresh_seq: BTreeMap::new(),
        }
    }

    fn find_dir_seq_key(&self, dir: &Path) -> Option<PathBuf> {
        self.dir_refresh_seq
            .keys()
            .find(|k| TabManager::paths_equal(k, dir))
            .cloned()
    }

    pub fn begin_dir_refresh(&mut self, dir: &Path) -> u64 {
        self.next_dir_seq += 1;
        let seq = self.next_dir_seq;
        let key = self
            .find_dir_seq_key(dir)
            .unwrap_or_else(|| dir.to_path_buf());
        self.dir_refresh_seq.insert(key, seq);
        seq
    }

    pub fn invalidate_dir_and_descendants(&mut self, target: &Path) {
        self.next_dir_seq += 1;
        let marker = self.next_dir_seq;
        let parent = target.parent().unwrap_or(Path::new(""));
        let keys: Vec<PathBuf> = self
            .dir_refresh_seq
            .keys()
            .filter(|k| {
                TabManager::path_matches_or_descendant(k, target)
                    || TabManager::paths_equal(k, parent)
            })
            .cloned()
            .collect();
        for key in keys {
            self.dir_refresh_seq.insert(key, marker);
        }
    }

    pub fn finish_dir_refresh(
        &mut self,
        dir: &Path,
        seq: u64,
        entries: Vec<WorkspaceEntry>,
        discovered_recoveries: Vec<RecoveryItem>,
    ) -> bool {
        let Some(key) = self.find_dir_seq_key(dir) else {
            return false;
        };
        if self.dir_refresh_seq.get(&key) != Some(&seq) {
            return false;
        }
        self.apply_directory_listing(&key, entries, discovered_recoveries);
        true
    }

    /// Records a directory listing failure only when `seq` is still the latest request for `dir`.
    pub fn fail_dir_refresh(&mut self, dir: &Path, seq: u64, err_msg: String) -> bool {
        let Some(key) = self.find_dir_seq_key(dir) else {
            return false;
        };
        if self.dir_refresh_seq.get(&key) != Some(&seq) {
            return false;
        }
        if self
            .loading_dir
            .as_deref()
            .is_some_and(|d| TabManager::paths_equal(d, &key))
        {
            self.loading_dir = None;
        }
        self.last_error = Some(err_msg);
        true
    }

    pub fn is_expanded(&self, dir: &Path) -> bool {
        self.expanded_dirs.contains(dir)
    }

    pub fn has_loaded_dir(&self, dir: &Path) -> bool {
        self.nodes_by_dir.contains_key(dir)
    }

    pub fn loaded_dirs(&self) -> Vec<PathBuf> {
        self.nodes_by_dir.keys().cloned().collect()
    }

    /// Applies one directory listing fetched on a worker thread, separating `.nexo-save-*`
    /// recovery directories safely without deleting them.
    pub fn apply_directory_listing(
        &mut self,
        dir: &Path,
        entries: Vec<WorkspaceEntry>,
        discovered_recoveries: Vec<RecoveryItem>,
    ) {
        let regular: Vec<WorkspaceEntry> = entries
            .into_iter()
            .filter(|e| !(e.kind == WorkspaceEntryKind::Directory && is_recovery_dir_name(&e.name)))
            .collect();
        self.nodes_by_dir.insert(dir.to_path_buf(), regular);

        // Merge recovery items discovered under `dir` while preserving items from other dirs.
        self.recovery_items
            .retain(|item| item.dir_path.parent().unwrap_or(Path::new("")) != dir);
        self.recovery_items.extend(discovered_recoveries);
        self.recovery_items
            .sort_by(|a, b| a.dir_path.cmp(&b.dir_path));

        if self.loading_dir.as_deref() == Some(dir) {
            self.loading_dir = None;
        }
        self.last_error = None;
        self.rebuild_visible_rows();
    }

    pub fn collapse_dir(&mut self, dir: &Path) {
        if !dir.as_os_str().is_empty() {
            self.expanded_dirs.remove(dir);
            self.rebuild_visible_rows();
        }
    }

    pub fn collapse_all(&mut self) {
        self.expanded_dirs.retain(|d| d.as_os_str().is_empty());
        self.rebuild_visible_rows();
    }

    pub fn expand_ancestors(&mut self, rel: &Path) {
        let mut cur = PathBuf::new();
        if let Some(parent) = rel.parent() {
            for comp in parent.components() {
                cur.push(comp);
                self.expanded_dirs.insert(cur.clone());
            }
        }
        self.rebuild_visible_rows();
    }

    pub fn target_parent_for_create(&self) -> PathBuf {
        match self.selected_row() {
            Some(row) if row.kind == WorkspaceEntryKind::Directory => row.relative_path.clone(),
            Some(row) => row
                .relative_path
                .parent()
                .unwrap_or(Path::new(""))
                .to_path_buf(),
            None => PathBuf::new(),
        }
    }

    pub fn apply_rename(&mut self, from: &Path, to: &Path) {
        self.invalidate_dir_and_descendants(from);
        let remap = |p: &Path| -> PathBuf {
            if TabManager::paths_equal(p, from) {
                to.to_path_buf()
            } else if let Some(rest) = TabManager::strip_path_prefix(p, from) {
                to.join(rest)
            } else {
                p.to_path_buf()
            }
        };
        let old_expanded = std::mem::take(&mut self.expanded_dirs);
        self.expanded_dirs = old_expanded.into_iter().map(|d| remap(&d)).collect();
        if let Some(sel) = self.selected_path.take() {
            self.selected_path = Some(remap(&sel));
        }
        let old_nodes = std::mem::take(&mut self.nodes_by_dir);
        for (dir, mut entries) in old_nodes {
            let new_dir = remap(&dir);
            let parent_of_from = from.parent().unwrap_or(Path::new(""));
            if TabManager::paths_equal(&dir, parent_of_from)
                && let Some(new_name) = to.file_name().map(|n| n.to_string_lossy().into_owned())
                && let Some(old_os) = from.file_name()
            {
                for entry in &mut entries {
                    if TabManager::path_component_eq(std::ffi::OsStr::new(&entry.name), old_os) {
                        entry.name = new_name.clone();
                    }
                }
            }
            self.nodes_by_dir.insert(new_dir, entries);
        }
        self.rebuild_visible_rows();
    }

    pub fn apply_remove(&mut self, target: &Path) {
        self.invalidate_dir_and_descendants(target);
        self.expanded_dirs
            .retain(|d| !TabManager::path_matches_or_descendant(d, target));
        if self
            .selected_path
            .as_ref()
            .is_some_and(|s| TabManager::path_matches_or_descendant(s, target))
        {
            self.selected_path = None;
        }
        self.nodes_by_dir
            .retain(|d, _| !TabManager::path_matches_or_descendant(d, target));
        if let Some(parent) = target.parent()
            && let Some(parent_key) = self
                .nodes_by_dir
                .keys()
                .find(|k| TabManager::paths_equal(k, parent))
                .cloned()
            && let Some(entries) = self.nodes_by_dir.get_mut(&parent_key)
            && let Some(name_os) = target.file_name()
        {
            entries
                .retain(|e| !TabManager::path_component_eq(std::ffi::OsStr::new(&e.name), name_os));
        }
        self.rebuild_visible_rows();
    }

    pub fn expand_dir(&mut self, dir: &Path) {
        self.expanded_dirs.insert(dir.to_path_buf());
        self.rebuild_visible_rows();
    }

    pub fn toggle_dir(&mut self, dir: &Path) -> bool {
        let now_expanded = if self.expanded_dirs.contains(dir) {
            self.expanded_dirs.remove(dir);
            false
        } else {
            self.expanded_dirs.insert(dir.to_path_buf());
            true
        };
        self.rebuild_visible_rows();
        now_expanded
    }

    pub fn selected_row(&self) -> Option<&ExplorerRow> {
        let sel = self.selected_path.as_ref()?;
        self.visible_rows.iter().find(|r| &r.relative_path == sel)
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.visible_rows.is_empty() {
            self.selected_path = None;
            return;
        }
        let current = self.selected_path.as_ref().and_then(|sel| {
            self.visible_rows
                .iter()
                .position(|r| &r.relative_path == sel)
        });
        let next_idx = match current {
            None => 0,
            Some(idx) => {
                let raw = idx as isize + delta;
                raw.clamp(0, (self.visible_rows.len() - 1) as isize) as usize
            }
        };
        self.selected_path = Some(self.visible_rows[next_idx].relative_path.clone());
    }

    pub fn move_selection_edge(&mut self, end: bool) {
        if let Some(row) = if end {
            self.visible_rows.last()
        } else {
            self.visible_rows.first()
        } {
            self.selected_path = Some(row.relative_path.clone());
        }
    }

    pub fn rebuild_visible_rows(&mut self) {
        self.visible_rows.clear();
        let root = PathBuf::new();
        self.push_dir_rows(&root, 0);
        if self.selected_path.is_none()
            && let Some(first) = self.visible_rows.first()
        {
            self.selected_path = Some(first.relative_path.clone());
        }
    }

    fn push_dir_rows(&mut self, dir: &Path, depth: usize) {
        let Some(entries) = self.nodes_by_dir.get(dir).cloned() else {
            return;
        };
        let mut sorted = entries;
        sorted.sort_by(|a, b| {
            let a_dir = a.kind == WorkspaceEntryKind::Directory;
            let b_dir = b.kind == WorkspaceEntryKind::Directory;
            b_dir.cmp(&a_dir).then_with(|| a.name.cmp(&b.name))
        });

        for entry in sorted {
            let rel = if dir.as_os_str().is_empty() {
                PathBuf::from(&entry.name)
            } else {
                dir.join(&entry.name)
            };
            let is_dir = entry.kind == WorkspaceEntryKind::Directory;
            let expanded = is_dir && self.expanded_dirs.contains(&rel);
            self.visible_rows.push(ExplorerRow {
                relative_path: rel.clone(),
                name: entry.name,
                depth,
                kind: entry.kind,
                expanded,
            });
            if expanded {
                self.push_dir_rows(&rel, depth + 1);
            }
        }
    }
}

/// Loads one directory and collects `.nexo-save-*` recovery metadata off the UI thread.
pub fn fetch_directory_snapshot(
    backend: &dyn WorkspaceBackend,
    dir: &Path,
) -> Result<(Vec<WorkspaceEntry>, Vec<RecoveryItem>), ServiceError> {
    let entries = backend.entries(dir)?;
    let mut recoveries = Vec::new();
    for entry in &entries {
        if entry.kind == WorkspaceEntryKind::Directory && is_recovery_dir_name(&entry.name) {
            let dir_path = if dir.as_os_str().is_empty() {
                PathBuf::from(&entry.name)
            } else {
                dir.join(&entry.name)
            };
            let previous_path = dir_path.join("previous");
            let has_previous = backend
                .entries(&dir_path)
                .map(|sub| {
                    sub.iter()
                        .any(|s| s.name == "previous" && s.kind == WorkspaceEntryKind::File)
                })
                .unwrap_or(false);
            recoveries.push(RecoveryItem {
                dir_path,
                previous_path,
                has_previous,
            });
        }
    }
    Ok((entries, recoveries))
}

/// Traverses regular workspace files off the UI thread for Quick Open indexing.
/// Skips `.nexo-save-*` recovery directories, `.git`, and symlinks, with bounded limits.
/// Returns `Err` if listing any visited directory fails so callers can preserve the last valid
/// snapshot.
pub fn collect_workspace_file_paths_checked(
    backend: &dyn WorkspaceBackend,
    max_files: usize,
) -> Result<Vec<PathBuf>, ServiceError> {
    const MAX_DIRS_VISITED: usize = 512;
    let mut files = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back(PathBuf::new());
    let mut dirs_visited = 0usize;

    while let Some(dir) = queue.pop_front() {
        if dirs_visited >= MAX_DIRS_VISITED || files.len() >= max_files {
            break;
        }
        dirs_visited += 1;

        let entries = backend.entries(&dir)?;
        for entry in entries {
            let rel = if dir.as_os_str().is_empty() {
                PathBuf::from(&entry.name)
            } else {
                dir.join(&entry.name)
            };
            match entry.kind {
                WorkspaceEntryKind::Directory => {
                    if !is_recovery_dir_name(&entry.name) && entry.name != ".git" {
                        queue.push_back(rel);
                    }
                }
                WorkspaceEntryKind::File => {
                    files.push(rel);
                    if files.len() >= max_files {
                        break;
                    }
                }
                WorkspaceEntryKind::Symlink | WorkspaceEntryKind::Other => {}
            }
        }
    }

    files.sort_by_key(|p| normalize_rel_display(p));
    Ok(files)
}

/// Traverses regular workspace files off the UI thread for Quick Open indexing,
/// returning an empty vector on traversal error.
pub fn collect_workspace_file_paths(
    backend: &dyn WorkspaceBackend,
    max_files: usize,
) -> Vec<PathBuf> {
    collect_workspace_file_paths_checked(backend, max_files).unwrap_or_default()
}

#[derive(Clone, Debug)]
enum StoredNode {
    File(String),
    Symlink,
}

#[derive(Default)]
struct MemoryFsState {
    nodes: BTreeMap<PathBuf, StoredNode>,
    dirs: BTreeSet<PathBuf>,
    forced_failures: BTreeMap<PathBuf, (ServiceError, bool)>,
}

/// Thread-safe in-memory workspace backend preserving `C-012` save/recovery/conflict semantics
/// for UI verification while `crates/ui` awaits shared Cargo `Grant` or `crates/app` wiring.
pub struct InMemoryWorkspaceBackend {
    id: WorkspaceId,
    name: String,
    state: Mutex<MemoryFsState>,
}

impl InMemoryWorkspaceBackend {
    pub fn empty(name: impl Into<String>) -> Self {
        let mut dirs = BTreeSet::new();
        dirs.insert(PathBuf::new());
        Self {
            id: next_workspace_id(),
            name: name.into(),
            state: Mutex::new(MemoryFsState {
                nodes: BTreeMap::new(),
                dirs,
                forced_failures: BTreeMap::new(),
            }),
        }
    }

    pub fn demo_workspace() -> Arc<Self> {
        let backend = Arc::new(Self::empty("Nexo-IDE"));
        backend.insert_file(
            "README.md",
            "# Nexo IDE\n\nEspacio de trabajo nativo en Rust + GPUI.\n\
             Soporte completo UTF-8 (áéíóú ñ 🚀), detección de cambios externos y recuperación segura `.nexo-save-*`.\n",
        );
        backend.insert_file(
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/contracts\", \"crates/editor-core\", \"crates/workspace\", \"crates/ui\"]\n",
        );
        backend.insert_file(
            "src/main.rs",
            "// Archivo principal de demostración\nfn main() {\n    println!(\"Hola Nexo IDE 🚀\");\n}\n",
        );
        backend.insert_file(
            "src/editor.rs",
            "pub struct Cursor {\n    pub line: usize,\n    pub col: usize,\n}\n\n\
             pub fn saludo() -> &'static str {\n    \"Edición fluida sin WebView\"\n}\n",
        );
        backend.insert_file(
            "themes/nexo-obsidian.json",
            "{\n  \"id\": \"nexo-obsidian\",\n  \"name\": \"Nexo Obsidian\"\n}\n",
        );
        backend.insert_file(
            "src/.nexo-save-1042-0/previous",
            "// Copia previa recuperada antes de un conflicto concurrente\nfn backup() {}\n",
        );
        backend.insert_symlink("external-link");
        backend
    }

    pub fn insert_file(&self, rel: impl AsRef<Path>, content: impl Into<String>) {
        let path = normalize_mem_path(rel.as_ref());
        let mut guard = self.state.lock().expect("lock memory backend");
        register_parent_dirs(&mut guard.dirs, &path);
        guard.nodes.insert(path, StoredNode::File(content.into()));
    }

    pub fn insert_symlink(&self, rel: impl AsRef<Path>) {
        let path = normalize_mem_path(rel.as_ref());
        let mut guard = self.state.lock().expect("lock memory backend");
        register_parent_dirs(&mut guard.dirs, &path);
        guard.nodes.insert(path, StoredNode::Symlink);
    }

    pub fn simulate_external_modification(
        &self,
        rel: impl AsRef<Path>,
        new_disk_text: impl Into<String>,
    ) {
        self.insert_file(rel, new_disk_text);
    }

    pub fn force_next_save_failure(
        &self,
        rel: impl AsRef<Path>,
        cause: ServiceError,
        create_recovery: bool,
    ) {
        let path = normalize_mem_path(rel.as_ref());
        let mut guard = self.state.lock().expect("lock memory backend");
        guard.forced_failures.insert(path, (cause, create_recovery));
    }

    pub fn disk_text(&self, rel: impl AsRef<Path>) -> Option<String> {
        let path = normalize_mem_path(rel.as_ref());
        let guard = self.state.lock().expect("lock memory backend");
        match guard.nodes.get(&path) {
            Some(StoredNode::File(s)) => Some(s.clone()),
            _ => None,
        }
    }
}

impl WorkspaceBackend for InMemoryWorkspaceBackend {
    fn workspace_id(&self) -> WorkspaceId {
        self.id
    }

    fn workspace_name(&self) -> &str {
        &self.name
    }

    fn entries(&self, relative: &Path) -> Result<Vec<WorkspaceEntry>, ServiceError> {
        check_relative_path(relative)?;
        let target = normalize_mem_path(relative);
        let guard = self
            .state
            .lock()
            .map_err(|_| ServiceError::Io(io::ErrorKind::Other))?;
        if !guard.dirs.contains(&target) {
            return Err(ServiceError::NotFound);
        }

        let mut seen: BTreeMap<String, WorkspaceEntryKind> = BTreeMap::new();
        for dir in &guard.dirs {
            if dir.as_os_str().is_empty() {
                continue;
            }
            if dir.parent().unwrap_or(Path::new("")) == target
                && let Some(name) = dir.file_name()
            {
                seen.insert(
                    name.to_string_lossy().into_owned(),
                    WorkspaceEntryKind::Directory,
                );
            }
        }
        for (path, node) in &guard.nodes {
            if path.parent().unwrap_or(Path::new("")) == target
                && let Some(name) = path.file_name()
            {
                let kind = match node {
                    StoredNode::File(_) => WorkspaceEntryKind::File,
                    StoredNode::Symlink => WorkspaceEntryKind::Symlink,
                };
                seen.insert(name.to_string_lossy().into_owned(), kind);
            }
        }
        Ok(seen
            .into_iter()
            .map(|(name, kind)| WorkspaceEntry { name, kind })
            .collect())
    }

    fn read(&self, relative: &Path) -> Result<OpenedWorkspaceFile, ServiceError> {
        check_relative_path(relative)?;
        let path = normalize_mem_path(relative);
        let guard = self
            .state
            .lock()
            .map_err(|_| ServiceError::Io(io::ErrorKind::Other))?;
        match guard.nodes.get(&path) {
            Some(StoredNode::File(text)) => Ok(OpenedWorkspaceFile {
                relative_path: path,
                text: text.clone(),
            }),
            Some(StoredNode::Symlink) => Err(ServiceError::OutsideWorkspace),
            None => Err(ServiceError::NotFound),
        }
    }

    fn save(
        &self,
        relative: &Path,
        expected_baseline: &str,
        text: String,
    ) -> Result<SaveOutcome, SaveFailure> {
        check_relative_path(relative).map_err(|cause| SaveFailure {
            cause,
            recovery: None,
        })?;
        if text.as_bytes().contains(&0) {
            return Err(SaveFailure {
                cause: ServiceError::UnsupportedContent,
                recovery: None,
            });
        }
        let path = normalize_mem_path(relative);
        let mut guard = self.state.lock().map_err(|_| SaveFailure {
            cause: ServiceError::Io(io::ErrorKind::Other),
            recovery: None,
        })?;

        if let Some((cause, with_recovery)) = guard.forced_failures.remove(&path) {
            let recovery = if with_recovery {
                let current_disk = match guard.nodes.get(&path) {
                    Some(StoredNode::File(s)) => s.clone(),
                    _ => expected_baseline.to_string(),
                };
                let rec = make_recovery_path(&path);
                register_parent_dirs(&mut guard.dirs, &rec);
                guard
                    .nodes
                    .insert(rec.clone(), StoredNode::File(current_disk));
                Some(rec)
            } else {
                None
            };
            return Err(SaveFailure { cause, recovery });
        }

        let current_disk = match guard.nodes.get(&path) {
            Some(StoredNode::File(s)) => s.clone(),
            Some(StoredNode::Symlink) => {
                return Err(SaveFailure {
                    cause: ServiceError::OutsideWorkspace,
                    recovery: None,
                });
            }
            None => {
                return Err(SaveFailure {
                    cause: ServiceError::ExternalModification,
                    recovery: None,
                });
            }
        };

        if current_disk != expected_baseline {
            return Err(SaveFailure {
                cause: ServiceError::ExternalModification,
                recovery: None,
            });
        }

        let recovery = make_recovery_path(&path);
        register_parent_dirs(&mut guard.dirs, &recovery);
        guard
            .nodes
            .insert(recovery.clone(), StoredNode::File(current_disk));
        guard
            .nodes
            .insert(path.clone(), StoredNode::File(text.clone()));

        Ok(SaveOutcome {
            relative_path: path,
            saved_text: text,
            recovery,
        })
    }
}

fn make_recovery_path(target: &Path) -> PathBuf {
    let seq = NEXT_RECOVERY_SEQ.fetch_add(1, Ordering::Relaxed);
    let scratch = format!("{RECOVERY_DIR_PREFIX}{}-{seq}", std::process::id());
    target.with_file_name(scratch).join("previous")
}

fn normalize_mem_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        if let Component::Normal(s) = c {
            out.push(s);
        }
    }
    out
}

fn register_parent_dirs(dirs: &mut BTreeSet<PathBuf>, path: &Path) {
    let mut cur = path.parent();
    while let Some(dir) = cur {
        dirs.insert(dir.to_path_buf());
        if dir.as_os_str().is_empty() {
            break;
        }
        cur = dir.parent();
    }
}

fn check_relative_path(path: &Path) -> Result<(), ServiceError> {
    if path.components().any(|component| match component {
        Component::Normal(name) => cfg!(windows) && name.to_string_lossy().contains(':'),
        _ => true,
    }) {
        return Err(ServiceError::OutsideWorkspace);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_lists_separates_nexo_save_without_deleting_it() {
        let backend = InMemoryWorkspaceBackend::demo_workspace();
        let mut state = ExplorerState::new(backend.workspace_name());

        let (root_entries, root_rec) =
            fetch_directory_snapshot(backend.as_ref(), Path::new("")).expect("root snapshot");
        state.apply_directory_listing(Path::new(""), root_entries, root_rec);
        assert!(
            state
                .visible_rows
                .iter()
                .all(|r| !is_recovery_dir_name(&r.name))
        );

        let (src_entries, src_rec) =
            fetch_directory_snapshot(backend.as_ref(), Path::new("src")).expect("src snapshot");
        state.expand_dir(Path::new("src"));
        state.apply_directory_listing(Path::new("src"), src_entries, src_rec);

        assert!(
            state
                .visible_rows
                .iter()
                .all(|r| !is_recovery_dir_name(&r.name)),
            ".nexo-save-* must be hidden from normal file tree"
        );
        assert_eq!(state.recovery_items.len(), 1);
        assert!(state.recovery_items[0].has_previous);
        let recovered = backend
            .read(&state.recovery_items[0].previous_path)
            .expect("recovery file remains readable and undeleted");
        assert!(recovered.text.contains("Copia previa recuperada"));
    }

    #[test]
    fn explorer_keyboard_navigation_expand_collapse_and_open() {
        let backend = InMemoryWorkspaceBackend::demo_workspace();
        let mut state = ExplorerState::new(backend.workspace_name());
        let (root_entries, root_rec) =
            fetch_directory_snapshot(backend.as_ref(), Path::new("")).unwrap();
        state.apply_directory_listing(Path::new(""), root_entries, root_rec);

        // Directories sort before files: src, themes, Cargo.toml, README.md, external-link
        assert_eq!(state.visible_rows[0].name, "src");
        state.move_selection_edge(false);
        assert_eq!(state.selected_path, Some(PathBuf::from("src")));

        let (src_entries, src_rec) =
            fetch_directory_snapshot(backend.as_ref(), Path::new("src")).unwrap();
        state.expand_dir(Path::new("src"));
        state.apply_directory_listing(Path::new("src"), src_entries, src_rec);

        state.move_selection(1);
        assert_eq!(
            state.selected_path,
            Some(PathBuf::from("src").join("editor.rs"))
        );

        state.move_selection_edge(true);
        assert_eq!(state.selected_path, Some(PathBuf::from("external-link")));
    }

    #[test]
    fn backend_save_conflict_creates_recovery_and_preserves_data() {
        let backend = InMemoryWorkspaceBackend::demo_workspace();
        let opened = backend.read(Path::new("README.md")).unwrap();
        let outcome = backend
            .save(
                Path::new("README.md"),
                &opened.text,
                "# Editado limpio\n".into(),
            )
            .expect("initial save succeeds");
        assert!(path_is_inside_recovery(&outcome.recovery));
        assert_eq!(
            backend.disk_text(&outcome.recovery).as_deref(),
            Some(opened.text.as_str())
        );

        // External disk edit invalidates caller's old baseline
        backend.simulate_external_modification("README.md", "# Cambio externo\n");
        let err = backend
            .save(
                Path::new("README.md"),
                &outcome.saved_text,
                "# Sobrescritura\n".into(),
            )
            .expect_err("must reject external modification");
        assert_eq!(err.cause, ServiceError::ExternalModification);
        assert_eq!(
            backend.disk_text("README.md").as_deref(),
            Some("# Cambio externo\n")
        );
    }

    #[test]
    fn backend_rejects_symlink_and_nul_content() {
        let backend = InMemoryWorkspaceBackend::demo_workspace();
        assert_eq!(
            backend.read(Path::new("external-link")),
            Err(ServiceError::OutsideWorkspace)
        );
        let opened = backend.read(Path::new("README.md")).unwrap();
        let err = backend
            .save(Path::new("README.md"), &opened.text, "bad\0text".into())
            .expect_err("must reject NUL byte");
        assert_eq!(err.cause, ServiceError::UnsupportedContent);
    }

    #[test]
    fn workspaces_have_unique_ids_and_quick_open_collects_only_regular_files() {
        let ws_a = InMemoryWorkspaceBackend::demo_workspace();
        let ws_b = InMemoryWorkspaceBackend::empty("otra-carpeta");
        assert_ne!(ws_a.workspace_id(), ws_b.workspace_id());

        ws_a.insert_file(".git/HEAD", "ref: refs/heads/main\n");
        let files = collect_workspace_file_paths(ws_a.as_ref(), 128);
        assert!(files.contains(&PathBuf::from("README.md")));
        assert!(files.contains(&PathBuf::from("src/main.rs")));
        assert!(files.iter().all(|p| !path_is_inside_recovery(p)));
        assert!(files.iter().all(|p| !p.starts_with(".git")));
        assert!(!files.contains(&PathBuf::from("external-link")));
    }

    #[test]
    fn out_of_order_dir_refresh_and_unicode_mutations_reject_stale_listings() {
        let mut ex = ExplorerState::new("demo");
        let seq_old = ex.begin_dir_refresh(Path::new(""));
        let seq_new = ex.begin_dir_refresh(Path::new(""));
        assert!(ex.finish_dir_refresh(
            Path::new(""),
            seq_new,
            vec![WorkspaceEntry {
                name: "Árbol".into(),
                kind: WorkspaceEntryKind::Directory,
            }],
            Vec::new(),
        ));
        // Out-of-order older listing must be rejected
        assert!(!ex.finish_dir_refresh(
            Path::new(""),
            seq_old,
            vec![WorkspaceEntry {
                name: "Obsoleto.txt".into(),
                kind: WorkspaceEntryKind::File,
            }],
            Vec::new(),
        ));
        assert!(ex.visible_rows.iter().any(|r| r.name == "Árbol"));
        assert!(!ex.visible_rows.iter().any(|r| r.name == "Obsoleto.txt"));

        // Pre-mutation listing invalidated by remove/rename (exact case match)
        let seq_before_remove = ex.begin_dir_refresh(Path::new(""));
        ex.apply_remove(Path::new("árbol"));
        assert!(ex.visible_rows.iter().any(|r| r.name == "Árbol"));
        ex.apply_remove(Path::new("Árbol"));
        assert!(!ex.finish_dir_refresh(
            Path::new(""),
            seq_before_remove,
            vec![WorkspaceEntry {
                name: "Árbol".into(),
                kind: WorkspaceEntryKind::Directory,
            }],
            Vec::new(),
        ));
        assert!(!ex.visible_rows.iter().any(|r| r.name == "Árbol"));
    }

    #[test]
    fn out_of_order_dir_refresh_error_ignores_stale_failure_and_keeps_case_keys_distinct() {
        let mut ex = ExplorerState::new("demo");
        let seq_old = ex.begin_dir_refresh(Path::new("Dir"));
        ex.loading_dir = Some(PathBuf::from("Dir"));
        let seq_new = ex.begin_dir_refresh(Path::new("Dir"));
        let seq_lower = ex.begin_dir_refresh(Path::new("dir"));
        assert_ne!(seq_new, seq_lower);

        // Newer request completes first
        assert!(ex.finish_dir_refresh(
            Path::new("Dir"),
            seq_new,
            vec![WorkspaceEntry {
                name: "nuevo.txt".into(),
                kind: WorkspaceEntryKind::File,
            }],
            Vec::new(),
        ));
        assert!(ex.loading_dir.is_none());
        assert!(ex.last_error.is_none());

        // Stale failure from seq_old arrives later and must be ignored without setting last_error
        ex.loading_dir = Some(PathBuf::from("Dir"));
        assert!(!ex.fail_dir_refresh(Path::new("Dir"), seq_old, "Error obsoleto".into()));
        assert_eq!(ex.loading_dir.as_deref(), Some(Path::new("Dir")));
        assert!(ex.last_error.is_none());

        // Current failure on distinct lowercase key "dir" is accepted independently
        ex.loading_dir = Some(PathBuf::from("dir"));
        assert!(ex.fail_dir_refresh(Path::new("dir"), seq_lower, "Fallo en dir".into()));
        assert!(ex.loading_dir.is_none());
        assert_eq!(ex.last_error.as_deref(), Some("Fallo en dir"));
    }
}
