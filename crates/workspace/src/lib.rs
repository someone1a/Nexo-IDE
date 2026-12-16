//! Bounded UTF-8 file access anchored to an open workspace directory.

#[cfg(windows)]
mod explorer;

pub mod git_status;
pub mod search;

#[cfg(windows)]
pub use explorer::{index, is_explorer_recovery_name, live};

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};
use nexo_contracts::ServiceError;

const MAX_TEXT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DIRECTORY_ENTRIES: usize = 100_000;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub struct WorkspaceFiles {
    root: Dir,
    writes: Mutex<()>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub name: OsString,
    pub kind: EntryKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryKind {
    Directory,
    File,
    Symlink,
    Other,
}

/// A file version observed on disk. Use it as the baseline for a later save.
pub struct OpenedFile<'workspace> {
    workspace: &'workspace WorkspaceFiles,
    relative_path: PathBuf,
    text: String,
}

impl WorkspaceFiles {
    /// The caller authorizes the root. Later operations use paths relative to it.
    pub fn open(root: &Path) -> Result<Self, ServiceError> {
        Ok(Self {
            root: Dir::open_ambient_dir(root, ambient_authority()).map_err(io_error)?,
            writes: Mutex::new(()),
        })
    }

    /// Enumerate one directory. A blank path denotes the workspace root.
    pub fn entries(&self, relative: &Path) -> Result<Vec<Entry>, ServiceError> {
        check_relative(relative)?;
        let dir = if relative.as_os_str().is_empty() {
            self.root.try_clone()
        } else {
            self.root.open_dir(relative)
        }
        .map_err(io_error)?;
        let mut entries = Vec::new();
        for item in dir.entries().map_err(io_error)? {
            if entries.len() == MAX_DIRECTORY_ENTRIES {
                return Err(ServiceError::ResourceLimit);
            }
            let item = item.map_err(io_error)?;
            let kind = item.file_type().map_err(io_error)?;
            let kind = if kind.is_symlink() {
                EntryKind::Symlink
            } else if kind.is_dir() {
                EntryKind::Directory
            } else if kind.is_file() {
                EntryKind::File
            } else {
                EntryKind::Other
            };
            entries.push(Entry {
                name: item.file_name(),
                kind,
            });
        }
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    pub fn read(&self, relative: &Path) -> Result<OpenedFile<'_>, ServiceError> {
        let (parent, name) = self.parent_and_name(relative)?;
        Ok(OpenedFile {
            workspace: self,
            relative_path: relative.to_owned(),
            text: read_text(&parent, name)?,
        })
    }

    fn parent_and_name<'path>(
        &self,
        path: &'path Path,
    ) -> Result<(Dir, &'path OsStr), ServiceError> {
        check_relative(path)?;
        let name = path.file_name().ok_or(ServiceError::OutsideWorkspace)?;
        let parent = path.parent().ok_or(ServiceError::OutsideWorkspace)?;
        let dir = if parent.as_os_str().is_empty() {
            self.root.try_clone()
        } else {
            self.root.open_dir(parent)
        }
        .map_err(io_error)?;
        Ok((dir, name))
    }
}

impl OpenedFile<'_> {
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Publish the staged text without replacing a newly created destination.
    /// Returns the workspace-relative recovery copy of the previous file.
    pub fn save(&mut self, text: String) -> Result<PathBuf, SaveError> {
        if text.len() as u64 > MAX_TEXT_BYTES {
            return Err(ServiceError::ResourceLimit.into());
        }
        if text.as_bytes().contains(&0) {
            return Err(ServiceError::UnsupportedContent.into());
        }
        let _guard = self
            .workspace
            .writes
            .lock()
            .map_err(|_| ServiceError::Io(io::ErrorKind::Other))?;
        let (parent, name) = self.workspace.parent_and_name(&self.relative_path)?;
        verify_baseline(&parent, name, &self.text)?;
        let permissions = parent
            .symlink_metadata(name)
            .map_err(conflict_io)?
            .permissions();
        let scratch = format!(
            ".nexo-save-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        );
        parent.create_dir(&scratch).map_err(io_error)?;
        let recovery = self.relative_path.with_file_name(&scratch).join("previous");
        let mut moved = false;
        let result = (|| {
            let staging = parent.open_dir(&scratch).map_err(io_error)?;
            let mut file = staging
                .open_with("next", OpenOptions::new().write(true).create_new(true))
                .map_err(io_error)?;
            file.write_all(text.as_bytes()).map_err(io_error)?;
            file.set_permissions(permissions).map_err(io_error)?;
            file.sync_all().map_err(io_error)?;
            drop(file);
            verify_baseline(&parent, name, &self.text)?;
            // Move the actual destination out of the way, then check that exact
            // file. Hard-link publication cannot clobber a competing writer.
            parent
                .rename(name, &staging, "previous")
                .map_err(conflict_io)?;
            moved = true;
            let publication = publish_staged(&staging, &parent, name, &self.text);
            if publication.is_err()
                && staging
                    .symlink_metadata("previous")
                    .is_ok_and(|meta| meta.is_file())
            {
                // Restore only when the destination is still unoccupied.
                let _ = staging.hard_link("previous", &parent, name);
            }
            let _ = staging.remove_file("next");
            publication
        })();
        if !moved {
            if let Ok(staging) = parent.open_dir(&scratch) {
                let _ = staging.remove_file("next");
            }
            let _ = parent.remove_dir(&scratch);
        }
        result.map_err(|cause| SaveError {
            cause,
            recovery: moved.then(|| recovery.clone()),
        })?;
        self.text = text;
        Ok(recovery)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct SaveError {
    pub cause: ServiceError,
    pub recovery: Option<PathBuf>,
}

impl From<ServiceError> for SaveError {
    fn from(cause: ServiceError) -> Self {
        Self {
            cause,
            recovery: None,
        }
    }
}

fn publish_staged(
    staging: &Dir,
    parent: &Dir,
    name: &OsStr,
    baseline: &str,
) -> Result<(), ServiceError> {
    verify_baseline(staging, OsStr::new("previous"), baseline)?;
    staging.hard_link("next", parent, name).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            ServiceError::ExternalModification
        } else {
            io_error(error)
        }
    })
}

fn verify_baseline(dir: &Dir, name: &OsStr, baseline: &str) -> Result<(), ServiceError> {
    match read_text(dir, name) {
        Ok(current) if current == baseline => Ok(()),
        Ok(_)
        | Err(
            ServiceError::NotFound
            | ServiceError::UnsupportedContent
            | ServiceError::OutsideWorkspace
            | ServiceError::ResourceLimit,
        ) => Err(ServiceError::ExternalModification),
        Err(error) => Err(error),
    }
}

fn check_relative(path: &Path) -> Result<(), ServiceError> {
    if path.components().any(|component| match component {
        Component::Normal(name) => cfg!(windows) && name.to_string_lossy().contains(':'),
        _ => true,
    }) {
        return Err(ServiceError::OutsideWorkspace);
    }
    Ok(())
}

fn read_text(dir: &Dir, name: &OsStr) -> Result<String, ServiceError> {
    read_text_with_limit(dir, name, MAX_TEXT_BYTES)
}

fn read_text_with_limit(dir: &Dir, name: &OsStr, limit: u64) -> Result<String, ServiceError> {
    let metadata = dir.symlink_metadata(name).map_err(io_error)?;
    if metadata.is_symlink() {
        return Err(ServiceError::OutsideWorkspace);
    }
    if !metadata.is_file() {
        return Err(ServiceError::UnsupportedContent);
    }
    if metadata.len() > limit {
        return Err(ServiceError::ResourceLimit);
    }
    let mut bytes = Vec::new();
    let opened = dir.open(name).map_err(io_error)?;
    if !opened.metadata().map_err(io_error)?.is_file() {
        return Err(ServiceError::UnsupportedContent);
    }
    opened
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > limit {
        return Err(ServiceError::ResourceLimit);
    }
    if bytes.contains(&0) {
        return Err(ServiceError::UnsupportedContent);
    }
    String::from_utf8(bytes).map_err(|_| ServiceError::UnsupportedContent)
}

fn io_error(error: io::Error) -> ServiceError {
    match error.kind() {
        io::ErrorKind::NotFound => ServiceError::NotFound,
        kind => ServiceError::Io(kind),
    }
}

fn conflict_io(error: io::Error) -> ServiceError {
    if error.kind() == io::ErrorKind::NotFound {
        return ServiceError::ExternalModification;
    }
    io_error(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn lists_and_saves_utf8_without_normalizing_line_endings() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("src")).unwrap();
        let path = temp.path().join("src/file.txt");
        fs::write(&path, "é\r\n🚀\n").unwrap();
        let workspace = WorkspaceFiles::open(temp.path()).unwrap();
        let entries = workspace.entries(Path::new("")).unwrap();
        assert_eq!(
            entries,
            [Entry {
                name: "src".into(),
                kind: EntryKind::Directory
            }]
        );
        let mut file = workspace.read(Path::new("src/file.txt")).unwrap();
        assert_eq!(file.text(), "é\r\n🚀\n");
        let recovery = file.save("é\r\n中\n".into()).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "é\r\n中\n");
        assert_eq!(
            fs::read_to_string(temp.path().join(recovery)).unwrap(),
            "é\r\n🚀\n"
        );
    }

    #[test]
    fn rejects_an_external_change_or_delete_and_cleans_scratch_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("file");
        fs::write(&path, "base").unwrap();
        let workspace = WorkspaceFiles::open(temp.path()).unwrap();
        let mut file = workspace.read(Path::new("file")).unwrap();
        fs::write(&path, "same").unwrap();
        assert_eq!(
            file.save("user".into()),
            Err(ServiceError::ExternalModification.into())
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "same");
        assert_eq!(workspace.entries(Path::new("")).unwrap().len(), 1);
        fs::remove_file(path).unwrap();
        assert_eq!(
            file.save("user".into()),
            Err(ServiceError::ExternalModification.into())
        );
    }

    #[test]
    fn rejects_escape_and_unsupported_content() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("binary"), b"text\0").unwrap();
        let workspace = WorkspaceFiles::open(temp.path()).unwrap();
        assert!(matches!(
            workspace.read(Path::new("../outside")),
            Err(ServiceError::OutsideWorkspace)
        ));
        assert!(matches!(
            workspace.read(&temp.path().join("binary")),
            Err(ServiceError::OutsideWorkspace)
        ));
        assert!(matches!(
            workspace.read(Path::new("binary")),
            Err(ServiceError::UnsupportedContent)
        ));
    }

    #[test]
    fn competing_destination_and_modified_original_are_both_preserved() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("staging")).unwrap();
        let workspace = WorkspaceFiles::open(temp.path()).unwrap();
        let staging = workspace.root.open_dir("staging").unwrap();
        staging.write("previous", "external update").unwrap();
        staging.write("next", "editor update").unwrap();

        let name = OsStr::new("file");
        assert_eq!(
            publish_staged(&staging, &workspace.root, name, "baseline"),
            Err(ServiceError::ExternalModification)
        );
        assert!(!workspace.root.try_exists(name).unwrap());

        workspace.root.write(name, "competing destination").unwrap();
        assert_eq!(
            publish_staged(&staging, &workspace.root, name, "external update"),
            Err(ServiceError::ExternalModification)
        );
        assert_eq!(
            workspace.root.read_to_string(name).unwrap(),
            "competing destination"
        );
        assert_eq!(
            staging.read_to_string("previous").unwrap(),
            "external update"
        );
    }

    #[cfg(windows)]
    #[test]
    fn rejects_windows_junction_leaving_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("file"), "private").unwrap();
        let escaped = root.path().join("escape");
        // A junction exercises reparse-point traversal without administrator privileges.
        let status = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg("New-Item -ItemType Junction -Path $env:NEXO_TEST_LINK -Target $env:NEXO_TEST_TARGET -ErrorAction Stop | Out-Null")
            .env("NEXO_TEST_LINK", &escaped)
            .env("NEXO_TEST_TARGET", outside.path())
            .status()
            .unwrap();
        assert!(status.success());
        let workspace = WorkspaceFiles::open(root.path()).unwrap();
        let result = workspace.read(Path::new("escape/file"));
        let query = search::SearchQuery::compile("private", false, true, &[]).unwrap();
        let (sender, receiver) = std::sync::mpsc::sync_channel(4);
        let summary = query
            .global(
                &workspace,
                &std::sync::atomic::AtomicBool::new(false),
                &sender,
            )
            .unwrap();
        assert_eq!(summary.hits, 0);
        assert!(receiver.try_recv().is_err());
        fs::remove_dir(&escaped).unwrap();
        assert!(result.is_err());
        assert_eq!(
            fs::read_to_string(outside.path().join("file")).unwrap(),
            "private"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symbolic_links_outside_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("file"), "private").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
        let workspace = WorkspaceFiles::open(root.path()).unwrap();
        assert!(workspace.read(Path::new("escape/file")).is_err());
        assert_eq!(
            workspace.entries(Path::new("")).unwrap()[0].kind,
            EntryKind::Symlink
        );
    }
}
