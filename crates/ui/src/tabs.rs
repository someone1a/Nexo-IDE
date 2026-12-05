//! Multi-document tab manager, dirty close confirmation, conflict/recovery banners (`A-012`).

use std::path::{Path, PathBuf};

use nexo_contracts::ServiceError;

use crate::explorer::{SaveFailure, SaveOutcome, normalize_rel_display};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TabId(pub u64);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DocumentSyncState {
    Clean,
    Modified,
    ExternalConflict {
        message: String,
        recovery: Option<PathBuf>,
    },
    SaveFailed {
        cause: ServiceError,
        message: String,
        recovery: Option<PathBuf>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClosePromptState {
    pub tab_id: TabId,
    pub title: String,
}

#[derive(Clone, Debug)]
pub struct DocumentTab {
    pub id: TabId,
    pub title: String,
    pub relative_path: Option<PathBuf>,
    pub baseline_text: Option<String>,
    pub is_read_only_recovery: bool,
    pub latest_recovery_path: Option<PathBuf>,
    pub sync_state: DocumentSyncState,
    pub is_saving: bool,
}

impl DocumentTab {
    pub fn display_subtitle(&self) -> String {
        if let Some(path) = &self.relative_path {
            normalize_rel_display(path)
        } else {
            self.title.clone()
        }
    }
}

pub fn describe_service_error(cause: &ServiceError) -> &'static str {
    match cause {
        ServiceError::ExternalModification => {
            "El archivo cambió en disco fuera del editor. No se sobrescribió."
        }
        ServiceError::OutsideWorkspace => {
            "Ruta bloqueada por límites del workspace o enlace simbólico."
        }
        ServiceError::UnsupportedContent => {
            "Contenido no compatible (binario, byte NUL o UTF-8 inválido)."
        }
        ServiceError::ResourceLimit => "El archivo supera el límite de tamaño soportado (16 MiB).",
        ServiceError::NotFound => "El archivo ya no existe en el workspace.",
        ServiceError::StaleRevision { .. } => "La revisión del documento quedó desactualizada.",
        ServiceError::InvalidRange => "Rango de edición inválido.",
        ServiceError::Cancelled => "Operación cancelada.",
        ServiceError::Io(_) => "Error de entrada/salida al acceder al almacenamiento.",
        _ => "Error al operar con el archivo del workspace.",
    }
}

#[derive(Debug, Default)]
pub struct TabManager {
    next_id: u64,
    pub tabs: Vec<DocumentTab>,
    pub active: Option<TabId>,
    mru: Vec<TabId>,
    pub close_prompt: Option<ClosePromptState>,
}

impl TabManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active_tab(&self) -> Option<&DocumentTab> {
        let id = self.active?;
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut DocumentTab> {
        let id = self.active?;
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn tab(&self, id: TabId) -> Option<&DocumentTab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn tab_mut(&mut self, id: TabId) -> Option<&mut DocumentTab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn find_by_path(&self, rel: &Path) -> Option<TabId> {
        self.tabs
            .iter()
            .find(|t| t.relative_path.as_deref() == Some(rel))
            .map(|t| t.id)
    }

    /// Registers a new tab or activates an existing tab for `relative_path`.
    /// Returns `(tab_id, newly_created)`.
    pub fn open_tab(
        &mut self,
        title: impl Into<String>,
        relative_path: Option<PathBuf>,
        baseline_text: Option<String>,
        is_read_only_recovery: bool,
    ) -> (TabId, bool) {
        if let Some(ref rel) = relative_path
            && let Some(existing) = self.find_by_path(rel)
        {
            self.activate(existing);
            return (existing, false);
        }

        self.next_id += 1;
        let id = TabId(self.next_id);
        self.tabs.push(DocumentTab {
            id,
            title: title.into(),
            relative_path,
            baseline_text,
            is_read_only_recovery,
            latest_recovery_path: None,
            sync_state: DocumentSyncState::Clean,
            is_saving: false,
        });
        self.activate(id);
        (id, true)
    }

    pub fn activate(&mut self, id: TabId) {
        if !self.tabs.iter().any(|t| t.id == id) {
            return;
        }
        self.active = Some(id);
        self.mru.retain(|&x| x != id);
        self.mru.push(id);
    }

    pub fn cycle_tab(&mut self, forward: bool) -> Option<TabId> {
        if self.tabs.is_empty() {
            return None;
        }
        let cur_idx = self
            .active
            .and_then(|id| self.tabs.iter().position(|t| t.id == id))
            .unwrap_or(0);
        let len = self.tabs.len();
        let next_idx = if forward {
            (cur_idx + 1) % len
        } else {
            (cur_idx + len - 1) % len
        };
        let next_id = self.tabs[next_idx].id;
        self.activate(next_id);
        Some(next_id)
    }

    pub fn set_dirty_status(&mut self, id: TabId, is_dirty: bool) {
        let Some(tab) = self.tab_mut(id) else {
            return;
        };
        match &tab.sync_state {
            DocumentSyncState::Clean if is_dirty => {
                tab.sync_state = DocumentSyncState::Modified;
            }
            DocumentSyncState::Modified if !is_dirty => {
                tab.sync_state = DocumentSyncState::Clean;
            }
            _ => {}
        }
    }

    /// Requests closing `id`. If `is_dirty`, keeps the tab open and activates `close_prompt`.
    /// Returns `true` if the tab was closed immediately.
    pub fn request_close(&mut self, id: TabId, is_dirty: bool) -> bool {
        let Some(tab) = self.tab(id) else {
            return false;
        };
        let title = tab.title.clone();
        if is_dirty {
            self.activate(id);
            self.close_prompt = Some(ClosePromptState { tab_id: id, title });
            return false;
        }
        self.force_close(id);
        true
    }

    pub fn force_close(&mut self, id: TabId) {
        self.tabs.retain(|t| t.id != id);
        self.mru.retain(|&x| x != id);
        if self.close_prompt.as_ref().is_some_and(|p| p.tab_id == id) {
            self.close_prompt = None;
        }
        if self.active == Some(id) {
            self.active = self
                .mru
                .last()
                .copied()
                .or_else(|| self.tabs.last().map(|t| t.id));
        }
    }

    pub fn cancel_close_prompt(&mut self) {
        self.close_prompt = None;
    }

    pub fn mark_saving(&mut self, id: TabId, saving: bool) {
        if let Some(tab) = self.tab_mut(id) {
            tab.is_saving = saving;
        }
    }

    pub fn apply_save_success(&mut self, id: TabId, outcome: SaveOutcome) {
        if let Some(tab) = self.tab_mut(id) {
            tab.is_saving = false;
            tab.baseline_text = Some(outcome.saved_text);
            tab.latest_recovery_path = Some(outcome.recovery);
            tab.sync_state = DocumentSyncState::Clean;
        }
    }

    /// Records a save failure without modifying the buffer text or discarding dirty changes.
    pub fn apply_save_failure(&mut self, id: TabId, failure: SaveFailure) {
        if let Some(tab) = self.tab_mut(id) {
            tab.is_saving = false;
            let message = describe_service_error(&failure.cause).to_string();
            if let Some(ref rec) = failure.recovery {
                tab.latest_recovery_path = Some(rec.clone());
            }
            tab.sync_state = match failure.cause {
                ServiceError::ExternalModification => DocumentSyncState::ExternalConflict {
                    message,
                    recovery: failure.recovery,
                },
                other => DocumentSyncState::SaveFailed {
                    cause: other,
                    message,
                    recovery: failure.recovery,
                },
            };
        }
    }

    pub fn apply_external_conflict(&mut self, id: TabId, message: impl Into<String>) {
        if let Some(tab) = self.tab_mut(id) {
            let recovery = tab.latest_recovery_path.clone();
            tab.sync_state = DocumentSyncState::ExternalConflict {
                message: message.into(),
                recovery,
            };
        }
    }

    pub fn apply_disk_reload(&mut self, id: TabId, disk_text: String) {
        if let Some(tab) = self.tab_mut(id) {
            tab.is_saving = false;
            tab.baseline_text = Some(disk_text);
            tab.sync_state = DocumentSyncState::Clean;
        }
    }

    pub fn keep_editor_version(&mut self, id: TabId, is_dirty: bool) {
        if let Some(tab) = self.tab_mut(id) {
            tab.sync_state = if is_dirty {
                DocumentSyncState::Modified
            } else {
                DocumentSyncState::Clean
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_same_file_reuses_existing_tab_and_tracks_mru() {
        let mut mgr = TabManager::new();
        let (t1, c1) = mgr.open_tab(
            "README.md",
            Some(PathBuf::from("README.md")),
            Some("a".into()),
            false,
        );
        let (t2, c2) = mgr.open_tab(
            "main.rs",
            Some(PathBuf::from("src/main.rs")),
            Some("b".into()),
            false,
        );
        assert!(c1 && c2);
        assert_eq!(mgr.active, Some(t2));

        let (t1_again, c1_again) = mgr.open_tab(
            "README.md",
            Some(PathBuf::from("README.md")),
            Some("a".into()),
            false,
        );
        assert!(!c1_again);
        assert_eq!(t1_again, t1);
        assert_eq!(mgr.active, Some(t1));

        mgr.force_close(t1);
        assert_eq!(mgr.active, Some(t2));
    }

    #[test]
    fn closing_dirty_tab_opens_confirmation_until_resolved() {
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "editor.rs",
            Some(PathBuf::from("src/editor.rs")),
            Some("init".into()),
            false,
        );
        mgr.set_dirty_status(t1, true);

        assert!(!mgr.request_close(t1, true));
        assert!(mgr.close_prompt.is_some());
        assert_eq!(mgr.tabs.len(), 1);

        mgr.cancel_close_prompt();
        assert!(mgr.close_prompt.is_none());
        assert_eq!(mgr.tabs.len(), 1);

        mgr.force_close(t1);
        assert!(mgr.tabs.is_empty());
    }

    #[test]
    fn save_failure_preserves_dirty_state_and_exposes_recovery_path() {
        let mut mgr = TabManager::new();
        let path = PathBuf::from("src/editor.rs");
        let (t1, _) = mgr.open_tab("editor.rs", Some(path.clone()), Some("v1".into()), false);
        mgr.set_dirty_status(t1, true);

        let rec = PathBuf::from("src/.nexo-save-99-1/previous");
        mgr.apply_save_failure(
            t1,
            SaveFailure {
                cause: ServiceError::ExternalModification,
                recovery: Some(rec.clone()),
            },
        );

        let tab = mgr.tab(t1).unwrap();
        assert_eq!(tab.baseline_text.as_deref(), Some("v1"));
        assert_eq!(tab.latest_recovery_path.as_ref(), Some(&rec));
        assert!(matches!(
            tab.sync_state,
            DocumentSyncState::ExternalConflict {
                recovery: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn external_conflict_allows_reload_or_keeping_editor_buffer() {
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "README.md",
            Some(PathBuf::from("README.md")),
            Some("v1".into()),
            false,
        );
        mgr.apply_external_conflict(t1, "Cambio en disco");
        assert!(matches!(
            mgr.tab(t1).unwrap().sync_state,
            DocumentSyncState::ExternalConflict { .. }
        ));

        mgr.keep_editor_version(t1, true);
        assert_eq!(mgr.tab(t1).unwrap().sync_state, DocumentSyncState::Modified);

        mgr.apply_disk_reload(t1, "v2".into());
        assert_eq!(mgr.tab(t1).unwrap().sync_state, DocumentSyncState::Clean);
        assert_eq!(mgr.tab(t1).unwrap().baseline_text.as_deref(), Some("v2"));
    }
}
