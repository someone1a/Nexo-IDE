//! Desktop composition over the same confined file service used by the core.

use std::io;
use std::path::{Path, PathBuf};

use nexo_contracts::{ServiceError, WorkspaceId};
use nexo_settings::{Preferences, Session, State};
use nexo_ui::explorer::{
    OpenedWorkspaceFile, SaveFailure, SaveOutcome, WorkspaceBackend, WorkspaceEntry,
    WorkspaceEntryKind, next_workspace_id, path_is_inside_recovery,
};
use nexo_workspace::{EntryKind, WorkspaceFiles};

pub struct DesktopWorkspace {
    id: WorkspaceId,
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
            id: next_workspace_id(),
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
    let open = Arc::new(move |root: &Path| load_workspace(root, &state_dir));
    if let Some(root) = initial_root {
        match open(root) {
            Ok(initial) => {
                config.initial_backend = Some(initial.backend);
                config.initial_state = initial.restored;
                config.on_persist_state = initial.on_persist_state;
            }
            Err(error) => config.empty_workspace_notice = Some(error),
        }
    }
    config.open_workspace = Some(open);
    config
}

fn load_workspace(
    root: &Path,
    state_dir: &Path,
) -> Result<nexo_ui::gpui_shell::LoadedWorkspaceLaunch, String> {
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
    Ok(LoadedWorkspaceLaunch {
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
    })
}

#[cfg(test)]
mod launch_tests {
    use super::*;
    use nexo_ui::gpui_shell::{
        ShellOptions, ShellPersistedState, ShellPreferences, ShellSessionSnapshot,
    };

    #[test]
    fn production_launch_is_empty_and_reopening_restores_real_files_with_new_identity() {
        let root = tempfile::tempdir().unwrap();
        let config_dir = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("real.txt"), "disco").unwrap();
        let config = production_config(None, config_dir.path().into(), ShellOptions::default());
        assert!(config.initial_backend.is_none());
        let open = config.open_workspace.unwrap();
        let first = open(root.path()).unwrap();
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
            config.initial_state.preferences.theme.as_deref(),
            Some("nexo-daylight")
        );
    }
}
