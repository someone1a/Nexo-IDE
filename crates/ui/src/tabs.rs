//! Multi-document tab manager, dirty close confirmation, conflict/recovery banners (`A-012`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use nexo_contracts::{Revision, ServiceError};

use crate::editor::EditorModel;
use crate::explorer::{OpenedWorkspaceFile, SaveFailure, SaveOutcome, normalize_rel_display};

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
    pub save_in_flight: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingSaveRequest {
    pub tab_id: TabId,
    pub model_generation: u64,
    pub op_seq: u64,
    pub relative_path: PathBuf,
    pub expected_revision: Revision,
    pub baseline_text: String,
    pub sent_text: String,
    pub close_after: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SaveCompletionEffect {
    IgnoredStale,
    SavedClean {
        close_tab: bool,
        recovery: PathBuf,
    },
    SavedWithSubsequentEdits {
        recovery: PathBuf,
    },
    Failed {
        cause: ServiceError,
        recovery: Option<PathBuf>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingReloadRequest {
    pub tab_id: TabId,
    pub model_generation: u64,
    pub op_seq: u64,
    pub relative_path: PathBuf,
    pub start_revision: Revision,
    pub read_only: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReloadCompletionEffect {
    IgnoredStale,
    ReplacedBuffer { text: String },
    PreservedLocalEditsOnRevisionChange,
    Failed { cause: ServiceError },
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
    pub model_generation: u64,
    pub next_op_seq: u64,
    pub active_save_seq: Option<u64>,
    pub active_reload_seq: Option<u64>,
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
    open_seq: u64,
    pending_opens: BTreeMap<PathBuf, u64>,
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
            .find(|t| {
                t.relative_path
                    .as_deref()
                    .is_some_and(|p| Self::paths_equal(p, rel))
            })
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
            model_generation: 1,
            next_op_seq: 0,
            active_save_seq: None,
            active_reload_seq: None,
        });
        self.activate(id);
        (id, true)
    }

    /// Registers an in-flight open request for `path` unless already open.
    pub fn begin_open(&mut self, path: &Path) -> Option<u64> {
        if self.find_by_path(path).is_some() {
            return None;
        }
        self.open_seq += 1;
        self.pending_opens.insert(path.to_path_buf(), self.open_seq);
        Some(self.open_seq)
    }

    /// Consumes a pending open token only if it matches the latest open request and no tab exists yet.
    pub fn finish_open(&mut self, path: &Path, seq: u64) -> bool {
        if self.pending_opens.get(path) != Some(&seq) {
            return false;
        }
        self.pending_opens.remove(path);
        self.find_by_path(path).is_none()
    }

    pub fn cancel_pending_open(&mut self, path: &Path) {
        self.pending_opens.remove(path);
    }

    pub fn has_pending_open_matching(&self, target: &Path) -> bool {
        self.pending_opens.keys().any(|p| {
            Self::path_matches_or_descendant(p, target)
                || Self::path_matches_or_descendant(target, p)
        })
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

    /// Requests closing `id`. Keeps the tab open when dirty or while a save is in flight.
    /// Returns `true` if the tab was closed immediately.
    pub fn request_close(&mut self, id: TabId, is_dirty: bool) -> bool {
        let Some(tab) = self.tab(id) else {
            return false;
        };
        let title = tab.title.clone();
        let save_in_flight = tab.is_saving || tab.active_save_seq.is_some();
        if is_dirty || save_in_flight {
            self.activate(id);
            self.close_prompt = Some(ClosePromptState {
                tab_id: id,
                title,
                save_in_flight,
            });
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

    /// Exact component-wise equality. Never folds case so case-sensitive directories
    /// on Windows and distinct Unicode entries are never conflated.
    pub fn path_component_eq(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
        a == b
    }

    /// Returns `true` when `path` is not an exact match/descendant of `target`, but would
    /// match or descend from `target` under case-insensitive folding (e.g. `nota.txt` vs `NOTA.txt`).
    /// Used solely to detect potential case-ambiguity so the backend can verify real file identity.
    pub fn path_or_descendant_case_ambiguous(path: &Path, target: &Path) -> bool {
        if Self::path_matches_or_descendant(path, target) {
            return false;
        }
        let mut p_comps = path
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir));
        for t_comp in target
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
        {
            let Some(p_comp) = p_comps.next() else {
                return false;
            };
            let a = p_comp.as_os_str();
            let b = t_comp.as_os_str();
            if a != b && a.to_string_lossy().to_lowercase() != b.to_string_lossy().to_lowercase() {
                return false;
            }
        }
        true
    }

    /// Collects any open tab `(Some(tab_id), path)` or pending open `(None, path)` whose path
    /// is case-ambiguous with `target` (or a descendant/ancestor of it).
    pub fn collect_case_ambiguous_entries(&self, target: &Path) -> Vec<(Option<TabId>, PathBuf)> {
        let mut out = Vec::new();
        for tab in &self.tabs {
            if tab.is_read_only_recovery {
                continue;
            }
            if let Some(rel) = tab.relative_path.as_ref()
                && (Self::path_or_descendant_case_ambiguous(rel, target)
                    || Self::path_or_descendant_case_ambiguous(target, rel))
            {
                out.push((Some(tab.id), rel.clone()));
            }
        }
        for p in self.pending_opens.keys() {
            if Self::path_or_descendant_case_ambiguous(p, target)
                || Self::path_or_descendant_case_ambiguous(target, p)
            {
                out.push((None, p.clone()));
            }
        }
        out
    }

    /// Exact component-wise path equality, respecting Windows Unicode case-insensitivity.
    pub fn paths_equal(a: &Path, b: &Path) -> bool {
        let mut a_comps = a
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir));
        let mut b_comps = b
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir));
        loop {
            match (a_comps.next(), b_comps.next()) {
                (None, None) => return true,
                (Some(ca), Some(cb)) => {
                    if !Self::path_component_eq(ca.as_os_str(), cb.as_os_str()) {
                        return false;
                    }
                }
                _ => return false,
            }
        }
    }

    /// Strips `prefix` from `path` component-wise, returning the remaining relative suffix.
    pub fn strip_path_prefix(path: &Path, prefix: &Path) -> Option<PathBuf> {
        let mut p_comps = path
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir));
        for t_comp in prefix
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
        {
            let p_comp = p_comps.next()?;
            if !Self::path_component_eq(p_comp.as_os_str(), t_comp.as_os_str()) {
                return None;
            }
        }
        let mut rest = PathBuf::new();
        for comp in p_comps {
            rest.push(comp);
        }
        Some(rest)
    }

    /// Component-wise path match (exact or descendant), respecting Windows Unicode case-insensitivity.
    pub fn path_matches_or_descendant(path: &Path, target: &Path) -> bool {
        Self::strip_path_prefix(path, target).is_some()
    }

    /// Updates open tab paths & titles after a confirmed explorer rename, preserving
    /// buffer, generation, and sync state without conflating distinct case-sensitive entries.
    pub fn apply_explorer_rename(&mut self, from: &Path, to: &Path) -> Vec<TabId> {
        self.apply_explorer_rename_matching(from, to, |_| true)
    }

    /// Updates only exact-matching, current tabs satisfying `should_update` after a confirmed
    /// explorer rename, preserving buffer, generation, and sync state.
    pub fn apply_explorer_rename_matching<F>(
        &mut self,
        from: &Path,
        to: &Path,
        should_update: F,
    ) -> Vec<TabId>
    where
        F: Fn(&DocumentTab) -> bool,
    {
        let from_len = from.components().count();
        let mut updated = Vec::new();
        for tab in &mut self.tabs {
            if tab.is_read_only_recovery {
                continue;
            }
            let Some(rel) = tab.relative_path.as_ref() else {
                continue;
            };
            if !Self::path_matches_or_descendant(rel, from) || !should_update(tab) {
                continue;
            }
            let mut new_path = to.to_path_buf();
            for comp in rel.components().skip(from_len) {
                new_path.push(comp);
            }
            tab.title = new_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| normalize_rel_display(&new_path));
            tab.relative_path = Some(new_path);
            updated.push(tab.id);
        }
        updated
    }

    /// Closes only matching tabs that satisfy `can_close` (e.g. clean and unchanged since dispatch),
    /// returning `(closed_ids, preserved_count)`.
    pub fn close_clean_tabs_for_removed<F>(
        &mut self,
        target: &Path,
        can_close: F,
    ) -> (Vec<TabId>, usize)
    where
        F: Fn(&DocumentTab) -> bool,
    {
        let mut to_close = Vec::new();
        let mut preserved = 0usize;
        for tab in &self.tabs {
            if tab.is_read_only_recovery {
                continue;
            }
            let Some(rel) = tab.relative_path.as_ref() else {
                continue;
            };
            if !Self::path_matches_or_descendant(rel, target) {
                continue;
            }
            if can_close(tab) {
                to_close.push(tab.id);
            } else {
                preserved += 1;
            }
        }
        for id in &to_close {
            self.force_close(*id);
        }
        (to_close, preserved)
    }

    /// Closes tabs matching `target` or its descendants after a confirmed recoverable removal.
    pub fn close_tabs_for_removed(&mut self, target: &Path) -> Vec<TabId> {
        self.close_clean_tabs_for_removed(target, |_| true).0
    }

    pub fn begin_save(
        &mut self,
        id: TabId,
        editor: &EditorModel,
        close_after: bool,
    ) -> Result<PendingSaveRequest, &'static str> {
        let Some(tab) = self.tab_mut(id) else {
            return Err("La pestaña ya no existe.");
        };
        if tab.is_read_only_recovery || editor.is_read_only() {
            return Err("Copia de recuperación (.nexo-save-*) en solo lectura; no se sobrescribe.");
        }
        if tab.active_reload_seq.is_some() {
            return Err("Hay una recarga desde disco en curso; espera antes de guardar.");
        }
        if tab.active_save_seq.is_some() || tab.is_saving {
            return Err("Ya existe un guardado en curso para este documento.");
        }
        let Some(rel) = tab.relative_path.clone() else {
            return Err("El documento no tiene ruta asociada.");
        };
        tab.next_op_seq += 1;
        let op_seq = tab.next_op_seq;
        tab.active_save_seq = Some(op_seq);
        tab.is_saving = true;
        Ok(PendingSaveRequest {
            tab_id: id,
            model_generation: tab.model_generation,
            op_seq,
            relative_path: rel,
            expected_revision: editor.revision(),
            baseline_text: tab.baseline_text.clone().unwrap_or_default(),
            sent_text: editor.text().to_string(),
            close_after,
        })
    }

    pub fn complete_save(
        &mut self,
        req: &PendingSaveRequest,
        result: Result<SaveOutcome, SaveFailure>,
        editor: Option<&mut EditorModel>,
    ) -> SaveCompletionEffect {
        let Some(tab) = self.tab_mut(req.tab_id) else {
            return SaveCompletionEffect::IgnoredStale;
        };
        if tab.relative_path.as_ref() != Some(&req.relative_path)
            || tab.model_generation != req.model_generation
            || tab.active_save_seq != Some(req.op_seq)
        {
            return SaveCompletionEffect::IgnoredStale;
        }
        tab.active_save_seq = None;
        tab.is_saving = false;

        match result {
            Ok(outcome) => {
                tab.baseline_text = Some(outcome.saved_text);
                tab.latest_recovery_path = Some(outcome.recovery.clone());
                let saved_exact_revision = editor
                    .map(|ed| {
                        ed.mark_saved_revision(req.expected_revision).is_ok() && !ed.is_dirty()
                    })
                    .unwrap_or(false);
                if saved_exact_revision {
                    tab.sync_state = DocumentSyncState::Clean;
                    SaveCompletionEffect::SavedClean {
                        close_tab: req.close_after,
                        recovery: outcome.recovery,
                    }
                } else {
                    tab.sync_state = DocumentSyncState::Modified;
                    SaveCompletionEffect::SavedWithSubsequentEdits {
                        recovery: outcome.recovery,
                    }
                }
            }
            Err(failure) => {
                let cause = failure.cause.clone();
                let recovery = failure.recovery.clone();
                self.apply_save_failure(req.tab_id, failure);
                SaveCompletionEffect::Failed { cause, recovery }
            }
        }
    }

    pub fn begin_reload(
        &mut self,
        id: TabId,
        editor: &EditorModel,
    ) -> Result<PendingReloadRequest, &'static str> {
        let Some(tab) = self.tab_mut(id) else {
            return Err("La pestaña ya no existe.");
        };
        if tab.active_save_seq.is_some() || tab.is_saving {
            return Err("Hay un guardado en curso; espera a que finalice antes de recargar.");
        }
        if tab.active_reload_seq.is_some() {
            return Err("Ya existe una recarga desde disco en curso.");
        }
        let Some(rel) = tab.relative_path.clone() else {
            return Err("El documento no tiene ruta asociada.");
        };
        tab.next_op_seq += 1;
        let op_seq = tab.next_op_seq;
        tab.active_reload_seq = Some(op_seq);
        Ok(PendingReloadRequest {
            tab_id: id,
            model_generation: tab.model_generation,
            op_seq,
            relative_path: rel,
            start_revision: editor.revision(),
            read_only: tab.is_read_only_recovery || editor.is_read_only(),
        })
    }

    pub fn complete_reload(
        &mut self,
        req: &PendingReloadRequest,
        result: Result<OpenedWorkspaceFile, ServiceError>,
        editor: Option<&mut EditorModel>,
    ) -> ReloadCompletionEffect {
        let Some(tab) = self.tab_mut(req.tab_id) else {
            return ReloadCompletionEffect::IgnoredStale;
        };
        if tab.relative_path.as_ref() != Some(&req.relative_path)
            || tab.model_generation != req.model_generation
            || tab.active_reload_seq != Some(req.op_seq)
        {
            return ReloadCompletionEffect::IgnoredStale;
        }
        tab.active_reload_seq = None;

        let Some(ed) = editor else {
            return ReloadCompletionEffect::IgnoredStale;
        };

        if ed.revision() != req.start_revision {
            let recovery = tab.latest_recovery_path.clone();
            tab.sync_state = DocumentSyncState::ExternalConflict {
                message: "El documento se editó mientras se recargaba desde disco; se conservaron tus cambios.".into(),
                recovery,
            };
            return ReloadCompletionEffect::PreservedLocalEditsOnRevisionChange;
        }

        match result {
            Ok(opened) => {
                tab.model_generation += 1;
                *ed = if req.read_only {
                    EditorModel::from_text_read_only(&opened.text)
                } else {
                    EditorModel::from_text(&opened.text)
                };
                tab.baseline_text = Some(opened.text.clone());
                tab.sync_state = DocumentSyncState::Clean;
                ReloadCompletionEffect::ReplacedBuffer { text: opened.text }
            }
            Err(cause) => {
                self.apply_external_conflict(req.tab_id, describe_service_error(&cause));
                ReloadCompletionEffect::Failed { cause }
            }
        }
    }

    pub fn apply_save_failure(&mut self, id: TabId, failure: SaveFailure) {
        if let Some(tab) = self.tab_mut(id) {
            tab.is_saving = false;
            tab.active_save_seq = None;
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

        let mut ed = EditorModel::from_text("v1");
        let req = mgr.begin_reload(t1, &ed).unwrap();
        let eff = mgr.complete_reload(
            &req,
            Ok(OpenedWorkspaceFile {
                relative_path: PathBuf::from("README.md"),
                text: "v2".into(),
            }),
            Some(&mut ed),
        );
        assert_eq!(
            eff,
            ReloadCompletionEffect::ReplacedBuffer { text: "v2".into() }
        );
        assert_eq!(mgr.tab(t1).unwrap().sync_state, DocumentSyncState::Clean);
        assert_eq!(mgr.tab(t1).unwrap().baseline_text.as_deref(), Some("v2"));
    }

    struct Gate {
        state: std::sync::Mutex<(bool, bool)>, // (entered, released)
        cv: std::sync::Condvar,
    }

    impl Gate {
        fn new() -> std::sync::Arc<Self> {
            std::sync::Arc::new(Self {
                state: std::sync::Mutex::new((false, false)),
                cv: std::sync::Condvar::new(),
            })
        }

        fn arrive_and_wait(&self) {
            let mut guard = self.state.lock().unwrap();
            guard.0 = true;
            self.cv.notify_all();
            while !guard.1 {
                guard = self.cv.wait(guard).unwrap();
            }
        }

        fn wait_until_worker_entered(&self) {
            let mut guard = self.state.lock().unwrap();
            while !guard.0 {
                guard = self.cv.wait(guard).unwrap();
            }
        }

        fn release(&self) {
            let mut guard = self.state.lock().unwrap();
            guard.1 = true;
            self.cv.notify_all();
        }
    }

    #[test]
    fn edit_while_async_save_keeps_dirty_and_prevents_auto_close() {
        use crate::explorer::{InMemoryWorkspaceBackend, WorkspaceBackend};
        let backend = InMemoryWorkspaceBackend::demo_workspace();
        let opened = backend.read(Path::new("README.md")).unwrap();
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "README.md",
            Some(opened.relative_path.clone()),
            Some(opened.text.clone()),
            false,
        );
        let mut ed = EditorModel::from_text(&opened.text);
        ed.insert_text("rev1 ").unwrap();
        let rev1 = ed.revision();

        let req = mgr.begin_save(t1, &ed, true).expect("start save");
        assert!(
            mgr.begin_save(t1, &ed, false).is_err(),
            "reject concurrent save"
        );

        let gate = Gate::new();
        let worker_gate = gate.clone();
        let worker_backend = backend.clone();
        let worker_req = req.clone();
        let handle = std::thread::spawn(move || {
            worker_gate.arrive_and_wait();
            worker_backend.save(
                &worker_req.relative_path,
                &worker_req.baseline_text,
                worker_req.sent_text,
            )
        });

        gate.wait_until_worker_entered();
        // User continues editing while background save is running
        ed.insert_text("rev2").unwrap();
        assert_ne!(ed.revision(), rev1);
        // Attempting to close during pending save must keep tab open
        assert!(!mgr.request_close(t1, ed.is_dirty()));
        assert!(mgr.close_prompt.as_ref().is_some_and(|p| p.save_in_flight));
        mgr.cancel_close_prompt();

        gate.release();
        let save_res = handle.join().unwrap();
        let effect = mgr.complete_save(&req, save_res, Some(&mut ed));
        assert!(matches!(
            effect,
            SaveCompletionEffect::SavedWithSubsequentEdits { .. }
        ));
        assert!(ed.is_dirty(), "later revision must stay dirty");
        assert!(
            mgr.tab(t1).is_some(),
            "tab with posterior edits must not close"
        );
        assert_eq!(
            mgr.tab(t1).unwrap().baseline_text.as_deref(),
            Some(req.sent_text.as_str())
        );
        assert_eq!(
            backend.disk_text("README.md").as_deref(),
            Some(req.sent_text.as_str())
        );
    }

    #[test]
    fn edit_while_async_reload_discards_overwrite_and_preserves_buffer() {
        use crate::explorer::{InMemoryWorkspaceBackend, WorkspaceBackend};
        let backend = InMemoryWorkspaceBackend::demo_workspace();
        let opened = backend.read(Path::new("src/editor.rs")).unwrap();
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "editor.rs",
            Some(opened.relative_path.clone()),
            Some(opened.text.clone()),
            false,
        );
        let mut ed = EditorModel::from_text(&opened.text);

        let req = mgr.begin_reload(t1, &ed).unwrap();
        backend.simulate_external_modification("src/editor.rs", "// version en disco");

        let gate = Gate::new();
        let worker_gate = gate.clone();
        let worker_backend = backend.clone();
        let rel = req.relative_path.clone();
        let handle = std::thread::spawn(move || {
            worker_gate.arrive_and_wait();
            worker_backend.read(&rel)
        });

        gate.wait_until_worker_entered();
        // User edits local buffer while reload read is in flight
        ed.insert_text("// cambio local ").unwrap();
        assert!(ed.is_dirty());

        gate.release();
        let read_res = handle.join().unwrap();
        let effect = mgr.complete_reload(&req, read_res, Some(&mut ed));
        assert_eq!(
            effect,
            ReloadCompletionEffect::PreservedLocalEditsOnRevisionChange
        );
        assert!(ed.text().starts_with("// cambio local "));
        assert!(ed.is_dirty());
        assert!(matches!(
            mgr.tab(t1).unwrap().sync_state,
            DocumentSyncState::ExternalConflict { .. }
        ));
    }

    #[test]
    fn close_and_reopen_during_async_op_discards_stale_completion() {
        use crate::explorer::{InMemoryWorkspaceBackend, WorkspaceBackend};
        let backend = InMemoryWorkspaceBackend::demo_workspace();
        let opened = backend.read(Path::new("src/main.rs")).unwrap();
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "main.rs",
            Some(opened.relative_path.clone()),
            Some(opened.text.clone()),
            false,
        );
        let ed1 = EditorModel::from_text(&opened.text);
        let req = mgr.begin_reload(t1, &ed1).unwrap();

        let gate = Gate::new();
        let worker_gate = gate.clone();
        let worker_backend = backend.clone();
        let rel = req.relative_path.clone();
        let handle = std::thread::spawn(move || {
            worker_gate.arrive_and_wait();
            worker_backend.read(&rel)
        });

        gate.wait_until_worker_entered();
        // Close t1 and reopen same file as a new tab t2 while t1's reload is still in flight
        mgr.force_close(t1);
        let (t2, created) = mgr.open_tab(
            "main.rs",
            Some(PathBuf::from("src/main.rs")),
            Some(opened.text),
            false,
        );
        assert!(created && t2 != t1);
        let mut ed2 = EditorModel::from_text("// nueva edicion en t2");

        gate.release();
        let stale_read = handle.join().unwrap();
        let eff = mgr.complete_reload(&req, stale_read, Some(&mut ed2));
        assert_eq!(eff, ReloadCompletionEffect::IgnoredStale);
        assert_eq!(ed2.text(), "// nueva edicion en t2");
        assert!(mgr.tab(t2).is_some());
    }

    #[test]
    fn pending_save_blocks_reload_and_preserves_subsequent_edits_after_reload() {
        use crate::explorer::{InMemoryWorkspaceBackend, WorkspaceBackend};
        let backend = InMemoryWorkspaceBackend::demo_workspace();
        let opened = backend.read(Path::new("README.md")).unwrap();
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "README.md",
            Some(opened.relative_path.clone()),
            Some(opened.text.clone()),
            false,
        );
        let mut ed = EditorModel::from_text(&opened.text);
        ed.insert_text("guardado-1 ").unwrap();
        let save_req = mgr.begin_save(t1, &ed, false).expect("begin save");

        let gate = Gate::new();
        let worker_gate = gate.clone();
        let worker_backend = backend.clone();
        let req_clone = save_req.clone();
        let handle = std::thread::spawn(move || {
            worker_gate.arrive_and_wait();
            worker_backend.save(
                &req_clone.relative_path,
                &req_clone.baseline_text,
                req_clone.sent_text,
            )
        });

        gate.wait_until_worker_entered();
        // Incompatible reload during pending save must be rejected cleanly
        assert!(mgr.begin_reload(t1, &ed).is_err());

        gate.release();
        let save_res = handle.join().unwrap();
        assert!(matches!(
            mgr.complete_save(&save_req, save_res, Some(&mut ed)),
            SaveCompletionEffect::SavedClean {
                close_tab: false,
                ..
            }
        ));

        // Now reload succeeds cleanly, bumps generation, and subsequent edit stays dirty
        backend.simulate_external_modification("README.md", "disco-nuevo");
        let reload_req = mgr.begin_reload(t1, &ed).expect("begin reload after save");
        let disk_read = backend.read(Path::new("README.md"));
        assert_eq!(
            mgr.complete_reload(&reload_req, disk_read, Some(&mut ed)),
            ReloadCompletionEffect::ReplacedBuffer {
                text: "disco-nuevo".into()
            }
        );
        assert_eq!(mgr.tab(t1).unwrap().model_generation, 2);
        ed.insert_text("post-recarga ").unwrap();
        assert!(ed.is_dirty());
        assert_eq!(
            mgr.tab(t1).unwrap().baseline_text.as_deref(),
            Some("disco-nuevo")
        );
    }

    #[test]
    fn pending_reload_blocks_save_until_reload_finishes() {
        use crate::explorer::{InMemoryWorkspaceBackend, WorkspaceBackend};
        let backend = InMemoryWorkspaceBackend::demo_workspace();
        let opened = backend.read(Path::new("src/editor.rs")).unwrap();
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "editor.rs",
            Some(opened.relative_path.clone()),
            Some(opened.text.clone()),
            false,
        );
        let mut ed = EditorModel::from_text(&opened.text);
        let reload_req = mgr.begin_reload(t1, &ed).expect("begin reload");
        backend.simulate_external_modification("src/editor.rs", "reloaded-v2");

        let gate = Gate::new();
        let worker_gate = gate.clone();
        let worker_backend = backend.clone();
        let rel = reload_req.relative_path.clone();
        let handle = std::thread::spawn(move || {
            worker_gate.arrive_and_wait();
            worker_backend.read(&rel)
        });

        gate.wait_until_worker_entered();
        // Attempting to save while reload is in flight is rejected
        assert!(mgr.begin_save(t1, &ed, false).is_err());

        gate.release();
        let read_res = handle.join().unwrap();
        assert_eq!(
            mgr.complete_reload(&reload_req, read_res, Some(&mut ed)),
            ReloadCompletionEffect::ReplacedBuffer {
                text: "reloaded-v2".into()
            }
        );

        // Save now uses the new generation & updated baseline cleanly
        ed.insert_text("nuevo ").unwrap();
        let save_req = mgr.begin_save(t1, &ed, false).expect("save after reload");
        assert_eq!(save_req.model_generation, 2);
        assert_eq!(save_req.baseline_text, "reloaded-v2");
    }

    #[test]
    fn same_numeric_revision_across_distinct_generations_discards_stale_save() {
        use crate::explorer::{InMemoryWorkspaceBackend, WorkspaceBackend};
        let backend = InMemoryWorkspaceBackend::demo_workspace();
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "README.md",
            Some(PathBuf::from("README.md")),
            Some("v1".into()),
            false,
        );
        let mut ed = EditorModel::from_text("v1");
        ed.insert_text("edit-gen1 ").unwrap();
        assert_eq!(ed.revision(), Revision(1));
        assert_eq!(mgr.tab(t1).unwrap().model_generation, 1);

        // Deferred save captured at (generation=1, revision=1, close_after=true)
        let stale_save_req = mgr.begin_save(t1, &ed, true).unwrap();
        let outcome_gen1 = backend
            .save(
                Path::new("README.md"),
                &backend.read(Path::new("README.md")).unwrap().text,
                stale_save_req.sent_text.clone(),
            )
            .unwrap();

        // Force-clear active_save_seq to emulate completion arriving after a reload bumped generation
        mgr.tab_mut(t1).unwrap().active_save_seq = None;
        mgr.tab_mut(t1).unwrap().is_saving = false;
        let reset_ed = EditorModel::from_text(&stale_save_req.sent_text);
        ed = reset_ed;
        let reload_req = mgr.begin_reload(t1, &ed).unwrap();
        assert_eq!(
            mgr.complete_reload(
                &reload_req,
                Ok(OpenedWorkspaceFile {
                    relative_path: PathBuf::from("README.md"),
                    text: "disk-v2".into(),
                }),
                Some(&mut ed),
            ),
            ReloadCompletionEffect::ReplacedBuffer {
                text: "disk-v2".into()
            }
        );
        assert_eq!(mgr.tab(t1).unwrap().model_generation, 2);

        // User edits reloaded model to the exact same numerical Revision(1)
        ed.insert_text("edit-gen2 ").unwrap();
        assert_eq!(ed.revision(), Revision(1));

        // Out-of-order stale save completion from generation 1 must be ignored!
        let eff = mgr.complete_save(&stale_save_req, Ok(outcome_gen1), Some(&mut ed));
        assert_eq!(eff, SaveCompletionEffect::IgnoredStale);
        assert!(ed.is_dirty(), "generation 2 edit must remain dirty");
        assert!(mgr.tab(t1).is_some(), "tab must remain open");
        assert_eq!(
            mgr.tab(t1).unwrap().baseline_text.as_deref(),
            Some("disk-v2"),
            "baseline must preserve generation 2 disk text"
        );
    }

    #[test]
    fn auto_close_save_blocks_concurrent_reload_and_cancels_close_on_posterior_edit() {
        use crate::explorer::{InMemoryWorkspaceBackend, WorkspaceBackend};
        let backend = InMemoryWorkspaceBackend::demo_workspace();
        let opened = backend.read(Path::new("README.md")).unwrap();
        let mut mgr = TabManager::new();
        let (t1, _) = mgr.open_tab(
            "README.md",
            Some(opened.relative_path.clone()),
            Some(opened.text.clone()),
            false,
        );
        let mut ed = EditorModel::from_text(&opened.text);
        ed.insert_text("a ").unwrap();
        let req = mgr.begin_save(t1, &ed, true).unwrap();

        let gate = Gate::new();
        let wg = gate.clone();
        let wb = backend.clone();
        let wr = req.clone();
        let handle = std::thread::spawn(move || {
            wg.arrive_and_wait();
            wb.save(&wr.relative_path, &wr.baseline_text, wr.sent_text)
        });

        gate.wait_until_worker_entered();
        assert!(mgr.begin_reload(t1, &ed).is_err());
        ed.insert_text("b ").unwrap();

        gate.release();
        let res = handle.join().unwrap();
        let eff = mgr.complete_save(&req, res, Some(&mut ed));
        assert!(matches!(
            eff,
            SaveCompletionEffect::SavedWithSubsequentEdits { .. }
        ));
        assert!(ed.is_dirty());
        assert!(mgr.tab(t1).is_some());
    }

    #[test]
    fn out_of_order_save_and_open_completions_discard_stale_results() {
        use crate::explorer::InMemoryWorkspaceBackend;
        let _ = InMemoryWorkspaceBackend::demo_workspace();
        let mut mgr = TabManager::new();
        let rel = PathBuf::from("README.md");

        // Open #1 superseded by open #2 finishing first
        let open1 = mgr.begin_open(&rel).unwrap();
        let open2 = mgr.begin_open(&rel).unwrap();
        assert!(mgr.finish_open(&rel, open2));
        let (t1, _) = mgr.open_tab("README.md", Some(rel.clone()), Some("v1".into()), false);
        assert!(
            !mgr.finish_open(&rel, open1),
            "stale open1 must be discarded"
        );

        // Out-of-order save completions across two tabs for same path
        let mut ed1 = EditorModel::from_text("v1");
        ed1.insert_text("s1 ").unwrap();
        let save_req1 = mgr.begin_save(t1, &ed1, false).unwrap();

        mgr.force_close(t1);
        let (t2, _) = mgr.open_tab("README.md", Some(rel.clone()), Some("v2".into()), false);
        let mut ed2 = EditorModel::from_text("v2");
        ed2.insert_text("s2 ").unwrap();
        let save_req2 = mgr.begin_save(t2, &ed2, false).unwrap();

        // Save #2 finishes first cleanly
        let eff2 = mgr.complete_save(
            &save_req2,
            Ok(SaveOutcome {
                relative_path: rel.clone(),
                saved_text: save_req2.sent_text.clone(),
                recovery: PathBuf::from(".nexo-save-2/previous"),
            }),
            Some(&mut ed2),
        );
        assert!(matches!(
            eff2,
            SaveCompletionEffect::SavedClean {
                close_tab: false,
                ..
            }
        ));

        // Stale save #1 arrives out of order -> completely discarded
        let eff1 = mgr.complete_save(
            &save_req1,
            Ok(SaveOutcome {
                relative_path: rel,
                saved_text: save_req1.sent_text.clone(),
                recovery: PathBuf::from(".nexo-save-1/previous"),
            }),
            Some(&mut ed2),
        );
        assert_eq!(eff1, SaveCompletionEffect::IgnoredStale);
        assert_eq!(mgr.tab(t2).unwrap().baseline_text.as_deref(), Some("s2 v2"));
    }

    #[test]
    fn unicode_paths_and_selective_removal_preserve_dirty_tabs() {
        let mut mgr = TabManager::new();
        let (dirty_id, _) = mgr.open_tab(
            "Ítem.txt",
            Some(PathBuf::from("Árbol/Ítem.txt")),
            Some("v1".into()),
            false,
        );
        mgr.set_dirty_status(dirty_id, true);
        let (clean_id, _) = mgr.open_tab(
            "otro.txt",
            Some(PathBuf::from("Árbol/otro.txt")),
            Some("ok".into()),
            false,
        );

        assert!(!TabManager::path_matches_or_descendant(
            Path::new("Árbol/Ítem.txt"),
            Path::new("árbol")
        ));
        assert_eq!(mgr.find_by_path(Path::new("árbol/ítem.txt")), None);
        assert_eq!(
            mgr.find_by_path(Path::new("Árbol/Ítem.txt")),
            Some(dirty_id)
        );

        let (closed, preserved) = mgr.close_clean_tabs_for_removed(Path::new("Árbol"), |t| {
            t.sync_state != DocumentSyncState::Modified
        });
        assert_eq!(closed, vec![clean_id]);
        assert_eq!(preserved, 1);
        assert!(mgr.tab(dirty_id).is_some());
        assert!(mgr.tab(clean_id).is_none());
    }

    #[test]
    fn case_sensitive_pairs_are_never_conflated_across_find_rename_and_remove() {
        let mut mgr = TabManager::new();
        let (lower_id, created_lower) = mgr.open_tab(
            "nota.txt",
            Some(PathBuf::from("sub/nota.txt")),
            Some("uno".into()),
            false,
        );
        let (upper_id, created_upper) = mgr.open_tab(
            "NOTA.txt",
            Some(PathBuf::from("sub/NOTA.txt")),
            Some("dos".into()),
            false,
        );
        assert!(created_lower);
        assert!(created_upper);
        assert_ne!(lower_id, upper_id);
        assert_eq!(mgr.find_by_path(Path::new("sub/nota.txt")), Some(lower_id));
        assert_eq!(mgr.find_by_path(Path::new("sub/NOTA.txt")), Some(upper_id));
        assert!(TabManager::path_or_descendant_case_ambiguous(
            Path::new("sub/nota.txt"),
            Path::new("sub/NOTA.txt")
        ));

        let renamed =
            mgr.apply_explorer_rename(Path::new("sub/NOTA.txt"), Path::new("sub/otro.txt"));
        assert_eq!(renamed, vec![upper_id]);
        assert_eq!(
            mgr.tab(lower_id).and_then(|t| t.relative_path.as_deref()),
            Some(Path::new("sub/nota.txt"))
        );
        assert_eq!(
            mgr.tab(upper_id).and_then(|t| t.relative_path.as_deref()),
            Some(Path::new("sub/otro.txt"))
        );

        let (closed, preserved) =
            mgr.close_clean_tabs_for_removed(Path::new("sub/otro.txt"), |_| true);
        assert_eq!(closed, vec![upper_id]);
        assert_eq!(preserved, 0);
        assert!(mgr.tab(lower_id).is_some());
    }
}
