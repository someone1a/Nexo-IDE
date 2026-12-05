//! Desktop composition over the same confined file service used by the core.

use std::io;
use std::path::{Path, PathBuf};

use nexo_contracts::ServiceError;
use nexo_settings::{Preferences, Session, State};
use nexo_ui::explorer::{
    OpenedWorkspaceFile, SaveFailure, SaveOutcome, WorkspaceBackend, WorkspaceEntry,
    WorkspaceEntryKind, path_is_inside_recovery,
};
use nexo_workspace::{EntryKind, WorkspaceFiles};

pub struct DesktopWorkspace {
    files: WorkspaceFiles,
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
            files,
            name,
            state_path,
        })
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

impl WorkspaceBackend for DesktopWorkspace {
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
        if path_is_inside_recovery(relative) {
            return Err(failure(ServiceError::Io(io::ErrorKind::PermissionDenied)));
        }
        let mut file = self.files.read(relative).map_err(|error| match error {
            ServiceError::NotFound
            | ServiceError::UnsupportedContent
            | ServiceError::ResourceLimit => failure(ServiceError::ExternalModification),
            other => failure(other),
        })?;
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_contracts::{Edit, TextRange};
    use nexo_editor_core::{DocumentBuffer, EditHistory};
    use std::fs;
    use std::sync::Arc;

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
