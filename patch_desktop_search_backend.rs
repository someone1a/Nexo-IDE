//! Parche para conectar DesktopWorkspace con el backend de búsqueda C-021
//!
//! Este parche implementa la conexión entre DesktopWorkspace y el backend real
//! de búsqueda para habilitar expresiones regulares desde la interfaz.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nexo_contracts::explorer::{
    ExplorerMutation, ExplorerMutationError, ExplorerMutationResult, ExplorerMutations,
    ExplorerTarget,
};
use nexo_contracts::recent::RecentWorkspaceService;
use nexo_contracts::{ServiceError, WorkspaceId};
use nexo_settings::recent::RecentWorkspaces;
use nexo_settings::{Preferences, Session, State};
use nexo_ui::explorer::{
    OpenedWorkspaceFile, SaveFailure, SaveOutcome, WorkspaceBackend, WorkspaceEntry,
    WorkspaceEntryKind, next_workspace_id,
};
use nexo_workspace::{EntryKind, WorkspaceFiles, is_explorer_recovery_name};

// Importar el backend de búsqueda real
use nexo_workspace::search::{SearchQuery, SearchError, WorkspaceSearchBackend};

pub struct DesktopWorkspace {
    id: WorkspaceId,
    files: WorkspaceFiles,
    name: String,
    state_path: PathBuf,
    // Campo para almacenar el backend de búsqueda real
    search_backend: Option<Arc<dyn WorkspaceSearchBackend>>,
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
            search_backend: None,
        })
    }

    /// Establece el backend de búsqueda real para este workspace
    pub fn set_search_backend(&mut self, backend: Arc<dyn WorkspaceSearchBackend>) {
        self.search_backend = Some(backend);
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

    /// Implementación del backend de búsqueda C-021 para habilitar expresiones regulares
    fn search_backend(&self) -> Option<&dyn WorkspaceSearchBackend> {
        self.search_backend.as_ref().map(|b| b.as_ref())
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