//! Explorer mutation dialogs, input validation, error messages, and worker execution (`A-022-S01`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use nexo_contracts::explorer::{
    ExplorerChange, ExplorerDirectoryIdentity, ExplorerEntryKind, ExplorerMutation,
    ExplorerMutationError, ExplorerMutationResult, ExplorerMutations, ExplorerTarget,
};
use nexo_contracts::{Revision, WorkspaceId};

use crate::explorer::normalize_rel_display;
use crate::tabs::{TabId, TabManager};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExplorerDialogKind {
    CreateFile {
        parent: PathBuf,
        parent_identity: ExplorerDirectoryIdentity,
    },
    CreateFolder {
        parent: PathBuf,
        parent_identity: ExplorerDirectoryIdentity,
    },
    Rename {
        target: ExplorerTarget,
    },
    ConfirmRemove {
        target: ExplorerTarget,
        affected_tabs: usize,
    },
}

impl ExplorerDialogKind {
    pub fn prepare_create(
        mutations: &dyn ExplorerMutations,
        workspace: WorkspaceId,
        parent: PathBuf,
        folder: bool,
    ) -> Result<Self, ExplorerMutationError> {
        let parent_identity = mutations.inspect_create_parent(workspace, &parent)?;
        Ok(if folder {
            Self::CreateFolder {
                parent,
                parent_identity,
            }
        } else {
            Self::CreateFile {
                parent,
                parent_identity,
            }
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExplorerDialogState {
    pub kind: ExplorerDialogKind,
    pub input: String,
    pub error: Option<String>,
    pub busy: bool,
}

impl ExplorerDialogState {
    pub fn new(kind: ExplorerDialogKind) -> Self {
        let input = match &kind {
            ExplorerDialogKind::Rename { target } => target
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            _ => String::new(),
        };
        Self {
            kind,
            input,
            error: None,
            busy: false,
        }
    }

    pub fn is_text_input(&self) -> bool {
        !matches!(self.kind, ExplorerDialogKind::ConfirmRemove { .. })
    }

    pub fn push_str(&mut self, s: &str) {
        if self.is_text_input() && !self.busy {
            self.input.push_str(s);
            self.error = None;
        }
    }

    pub fn backspace(&mut self) {
        if self.is_text_input() && !self.busy {
            self.input.pop();
            self.error = None;
        }
    }
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn validate_single_segment(segment: &str) -> Result<String, String> {
    if segment.is_empty() {
        return Err("El nombre no puede estar vacío.".into());
    }
    if segment != segment.trim() {
        return Err("El nombre no puede comenzar ni terminar con espacios.".into());
    }
    if segment == "." || segment == ".." {
        return Err("Nombre reservado inválido.".into());
    }
    if segment.ends_with('.') || segment.ends_with(' ') {
        return Err("El nombre no puede terminar en punto o espacio.".into());
    }
    if segment.chars().any(|c| {
        c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    }) {
        return Err("El nombre contiene caracteres no permitidos.".into());
    }
    let lower = segment.to_ascii_lowercase();
    if lower.starts_with(".nexo-save-") {
        return Err("Prefijo reservado por la recuperación de Nexo IDE.".into());
    }
    if is_windows_reserved_name(segment) {
        return Err("Nombre de dispositivo reservado en Windows.".into());
    }
    Ok(segment.to_string())
}

/// Validates user input for explorer dialogs.
/// `CreateFolder` supports nested segments separated by `/` or `\`.
pub fn validate_explorer_input(
    kind: &ExplorerDialogKind,
    raw: &str,
) -> Result<Vec<String>, String> {
    match kind {
        ExplorerDialogKind::ConfirmRemove { .. } => Ok(Vec::new()),
        ExplorerDialogKind::CreateFile { .. } | ExplorerDialogKind::Rename { .. } => {
            if raw.contains('/') || raw.contains('\\') {
                return Err("Ingresa un único nombre sin separadores de carpeta.".into());
            }
            Ok(vec![validate_single_segment(raw)?])
        }
        ExplorerDialogKind::CreateFolder { .. } => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err("El nombre de la carpeta no puede estar vacío.".into());
            }
            if trimmed.starts_with('/') || trimmed.starts_with('\\') {
                return Err("No uses rutas absolutas; usa rutas relativas.".into());
            }
            let normalized = trimmed.replace('\\', "/");
            let trimmed_slash = normalized.trim_end_matches('/');
            let mut segments = Vec::new();
            for part in trimmed_slash.split('/') {
                if part.is_empty() {
                    return Err("La ruta contiene separadores vacíos.".into());
                }
                segments.push(validate_single_segment(part)?);
            }
            if segments.is_empty() {
                return Err("El nombre de la carpeta no puede estar vacío.".into());
            }
            Ok(segments)
        }
    }
}

pub fn describe_explorer_mutation_error(err: &ExplorerMutationError) -> String {
    match err {
        ExplorerMutationError::InvalidName => {
            "Nombre inválido o reservado; verifica caracteres y formato.".into()
        }
        ExplorerMutationError::OutsideWorkspace => {
            "Operación rechazada: la ruta queda fuera del workspace autorizado.".into()
        }
        ExplorerMutationError::ProtectedPath => {
            "Ruta protegida del sistema o copia de recuperación (.nexo-save-*).".into()
        }
        ExplorerMutationError::UnsupportedEntry => {
            "Tipo de entrada no soportado (por ejemplo, enlace simbólico).".into()
        }
        ExplorerMutationError::AlreadyExists => {
            "Ya existe un archivo o carpeta con ese nombre; no se sobrescribió.".into()
        }
        ExplorerMutationError::NotFound => "El archivo o carpeta ya no existe en disco.".into(),
        ExplorerMutationError::Conflict => {
            "La entrada cambió en disco antes de completar la operación; recarga e inténtalo de nuevo."
                .into()
        }
        ExplorerMutationError::WrongWorkspace => {
            "El workspace cambió mientras la operación estaba en curso.".into()
        }
        ExplorerMutationError::PermissionDenied => {
            "Permiso denegado por el sistema de archivos.".into()
        }
        ExplorerMutationError::Busy => {
            "El archivo o carpeta está en uso por otro proceso.".into()
        }
        ExplorerMutationError::Io(kind) => format!("Error de disco ({kind:?})."),
        _ => "Error inesperado al modificar el explorador.".into(),
    }
}

#[derive(Clone, Debug)]
pub struct ActiveExplorerMutation {
    pub workspace: (WorkspaceId, u64),
    pub op_seq: u64,
    pub locked_paths: Vec<PathBuf>,
    pub tab_snapshots: HashMap<TabId, (u64, Revision)>,
}

/// Resolves `active` on worker completion: always releases any lock owned by `(expected_ws, op_seq)`
/// or belonging to a previous workspace, returning `Some(active)` only when the result is still current.
pub fn take_explorer_mutation_on_completion(
    active: &mut Option<ActiveExplorerMutation>,
    current_ws: Option<(WorkspaceId, u64)>,
    current_op_seq: u64,
    expected_ws: (WorkspaceId, u64),
    op_seq: u64,
) -> Option<ActiveExplorerMutation> {
    let is_current = current_ws == Some(expected_ws) && op_seq == current_op_seq;
    let should_clear = active
        .as_ref()
        .is_some_and(|m| m.op_seq == op_seq || current_ws != Some(m.workspace));
    let taken = if should_clear { active.take() } else { None };
    if is_current { taken } else { None }
}

/// Returns `Some(message)` when `target` is case-ambiguous with any open tab or pending open.
pub fn check_ambiguous_explorer_paths(tabs: &TabManager, target: &Path) -> Option<String> {
    if tabs.collect_case_ambiguous_entries(target).is_empty() {
        None
    } else {
        Some(format!(
            "Operación rechazada: la ruta '{}' resulta ambigua respecto a pestañas abiertas o pendientes con distinto uso de mayúsculas.",
            normalize_rel_display(target)
        ))
    }
}

/// Checks whether renaming `from` to `to` collides with or is case-ambiguous with any open tab
/// or pending open, excluding only the exact `from` entry and its exact descendants.
pub fn check_ambiguous_explorer_rename(
    tabs: &TabManager,
    from: &Path,
    to: &Path,
) -> Option<String> {
    let is_excluded_origin =
        |candidate: &Path| TabManager::path_matches_or_descendant(candidate, from);
    let has_ambiguous = tabs
        .collect_case_ambiguous_entries(to)
        .into_iter()
        .any(|(_, p)| !is_excluded_origin(&p));
    let has_exact_dest_collision = !TabManager::paths_equal(from, to)
        && (tabs.tabs.iter().any(|t| {
            !t.is_read_only_recovery
                && t.relative_path.as_ref().is_some_and(|p| {
                    !is_excluded_origin(p)
                        && (TabManager::path_matches_or_descendant(p, to)
                            || TabManager::path_matches_or_descendant(to, p))
                })
        }) || tabs.has_pending_open_matching(to));
    if has_ambiguous || has_exact_dest_collision {
        Some(format!(
            "Operación rechazada: la ruta de destino '{}' resulta ambigua o colisiona con otra pestaña abierta o pendiente.",
            normalize_rel_display(to)
        ))
    } else {
        None
    }
}

/// Returns `true` when `candidate` is equal to, a descendant of, or an ancestor of any locked path.
pub fn locks_path(locked_paths: &[PathBuf], candidate: &Path) -> bool {
    locked_paths.iter().any(|locked| {
        TabManager::path_matches_or_descendant(candidate, locked)
            || TabManager::path_matches_or_descendant(locked, candidate)
    })
}

/// Conservative lock check without pre-computed exceptions: blocks exact matches, ancestors,
/// descendants, and any case-ambiguous variant of a locked path.
pub fn locks_path_or_case_ambiguous(locked_paths: &[PathBuf], candidate: &Path) -> bool {
    locks_path(locked_paths, candidate)
        || locked_paths.iter().any(|locked| {
            TabManager::path_or_descendant_case_ambiguous(candidate, locked)
                || TabManager::path_or_descendant_case_ambiguous(locked, candidate)
        })
}

/// Outcome of an explorer mutation batch, preserving any intermediate confirmed creations on partial failure.
#[derive(Clone, Debug)]
pub struct ExplorerBatchOutcome {
    pub created: Vec<ExplorerMutationResult>,
    pub failed_path: Option<PathBuf>,
    pub final_result: Result<ExplorerMutationResult, ExplorerMutationError>,
}

/// Formats a user-visible error message that explicitly lists any folders created before a partial
/// failure as well as the failing path and error reason.
pub fn format_explorer_batch_error_message(
    outcome: &ExplorerBatchOutcome,
    err: &ExplorerMutationError,
) -> String {
    let reason = describe_explorer_mutation_error(err);
    if outcome.created.is_empty() {
        return reason;
    }
    let created_list: Vec<String> = outcome
        .created
        .iter()
        .filter_map(|r| match &r.change {
            ExplorerChange::Created { path, .. } => Some(normalize_rel_display(path)),
            _ => None,
        })
        .collect();
    match outcome.failed_path.as_deref() {
        Some(failed) => format!(
            "Creación parcial: se crearon [{}]; falló '{}': {}",
            created_list.join(", "),
            normalize_rel_display(failed),
            reason
        ),
        None => format!(
            "Creación parcial: se crearon [{}]; error posterior: {}",
            created_list.join(", "),
            reason
        ),
    }
}

/// Runs an explorer mutation (including multi-segment folder creation) synchronously on a background worker,
/// returning all confirmed `Created` results even if a later segment fails (without rolling back existing folders).
pub fn execute_explorer_mutation_batch(
    mutations: &dyn ExplorerMutations,
    workspace: WorkspaceId,
    kind: ExplorerDialogKind,
    segments: Vec<String>,
) -> ExplorerBatchOutcome {
    match kind {
        ExplorerDialogKind::CreateFile {
            parent,
            parent_identity,
        } => {
            let Some(name) = segments.into_iter().next() else {
                return ExplorerBatchOutcome {
                    created: Vec::new(),
                    failed_path: None,
                    final_result: Err(ExplorerMutationError::InvalidName),
                };
            };
            let candidate = if parent.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                parent.join(&name)
            };
            let res = mutations.mutate_explorer(
                workspace,
                ExplorerMutation::Create {
                    parent,
                    parent_identity,
                    name,
                    kind: ExplorerEntryKind::File,
                },
            );
            let failed_path = res.is_err().then_some(candidate);
            ExplorerBatchOutcome {
                created: Vec::new(),
                failed_path,
                final_result: res,
            }
        }
        ExplorerDialogKind::CreateFolder {
            mut parent,
            mut parent_identity,
        } => {
            let mut created = Vec::new();
            let total = segments.len();
            for (idx, seg) in segments.into_iter().enumerate() {
                let candidate = if parent.as_os_str().is_empty() {
                    PathBuf::from(&seg)
                } else {
                    parent.join(&seg)
                };
                let is_last = idx + 1 == total;
                if !is_last
                    && let Ok(existing) = mutations.inspect_explorer_target(workspace, &candidate)
                    && existing.kind == ExplorerEntryKind::Directory
                {
                    if existing.parent_identity != parent_identity {
                        return ExplorerBatchOutcome {
                            created,
                            failed_path: Some(candidate),
                            final_result: Err(ExplorerMutationError::Conflict),
                        };
                    }
                    parent_identity = ExplorerDirectoryIdentity {
                        volume: existing.stamp.volume,
                        file_id: existing.stamp.file_id,
                    };
                    parent = candidate;
                    continue;
                }
                match mutations.mutate_explorer(
                    workspace,
                    ExplorerMutation::Create {
                        parent: parent.clone(),
                        parent_identity,
                        name: seg,
                        kind: ExplorerEntryKind::Directory,
                    },
                ) {
                    Ok(res) => {
                        parent = candidate;
                        let next_identity = match &res.change {
                            ExplorerChange::Created {
                                directory_identity, ..
                            } => *directory_identity,
                            _ => None,
                        };
                        created.push(res);
                        if !is_last {
                            let Some(identity) = next_identity else {
                                return ExplorerBatchOutcome {
                                    created,
                                    failed_path: Some(parent),
                                    final_result: Err(ExplorerMutationError::UnsupportedEntry),
                                };
                            };
                            parent_identity = identity;
                        }
                    }
                    Err(err) => {
                        return ExplorerBatchOutcome {
                            created,
                            failed_path: Some(candidate),
                            final_result: Err(err),
                        };
                    }
                }
            }
            let final_result = created
                .last()
                .cloned()
                .ok_or(ExplorerMutationError::InvalidName);
            ExplorerBatchOutcome {
                created,
                failed_path: None,
                final_result,
            }
        }
        ExplorerDialogKind::Rename { target } => {
            let Some(name) = segments.into_iter().next() else {
                return ExplorerBatchOutcome {
                    created: Vec::new(),
                    failed_path: None,
                    final_result: Err(ExplorerMutationError::InvalidName),
                };
            };
            let res = match verify_target_before_mutation(mutations, workspace, &target) {
                Ok(()) => {
                    mutations.mutate_explorer(workspace, ExplorerMutation::Rename { target, name })
                }
                Err(err) => Err(err),
            };
            ExplorerBatchOutcome {
                created: Vec::new(),
                failed_path: None,
                final_result: res,
            }
        }
        ExplorerDialogKind::ConfirmRemove { target, .. } => {
            let res = match verify_target_before_mutation(mutations, workspace, &target) {
                Ok(()) => mutations.mutate_explorer(workspace, ExplorerMutation::Remove { target }),
                Err(err) => Err(err),
            };
            ExplorerBatchOutcome {
                created: Vec::new(),
                failed_path: None,
                final_result: res,
            }
        }
    }
}

fn verify_target_before_mutation(
    mutations: &dyn ExplorerMutations,
    workspace: WorkspaceId,
    expected: &ExplorerTarget,
) -> Result<(), ExplorerMutationError> {
    if expected.workspace != workspace {
        return Err(ExplorerMutationError::WrongWorkspace);
    }
    let live = mutations.inspect_explorer_target(workspace, &expected.path)?;
    if live.workspace != expected.workspace
        || live.path != expected.path
        || live.kind != expected.kind
        || live.stamp != expected.stamp
        || live.parent_identity != expected.parent_identity
    {
        return Err(ExplorerMutationError::Conflict);
    }
    Ok(())
}

/// Runs an explorer mutation synchronously on a background worker using the C-022-S01 backend.
pub fn execute_explorer_mutation_sync(
    mutations: &dyn ExplorerMutations,
    workspace: WorkspaceId,
    kind: ExplorerDialogKind,
    segments: Vec<String>,
) -> Result<ExplorerMutationResult, ExplorerMutationError> {
    execute_explorer_mutation_batch(mutations, workspace, kind, segments).final_result
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_contracts::explorer::{ExplorerChange, ExplorerEntryStamp};
    use std::sync::Mutex;

    fn dummy_parent_identity() -> nexo_contracts::explorer::ExplorerDirectoryIdentity {
        nexo_contracts::explorer::ExplorerDirectoryIdentity {
            volume: 1,
            file_id: [2; 16],
        }
    }

    fn dummy_stamp(size: i64) -> ExplorerEntryStamp {
        ExplorerEntryStamp {
            volume: 1,
            file_id: [0; 16],
            created: 1,
            modified: 1,
            changed: 1,
            size,
        }
    }

    struct FakeMutations {
        ws: WorkspaceId,
        calls: Mutex<Vec<ExplorerMutation>>,
    }

    impl ExplorerMutations for FakeMutations {
        fn inspect_explorer_target(
            &self,
            workspace: WorkspaceId,
            path: &std::path::Path,
        ) -> Result<ExplorerTarget, ExplorerMutationError> {
            if workspace != self.ws {
                return Err(ExplorerMutationError::WrongWorkspace);
            }
            Ok(ExplorerTarget {
                workspace,
                path: path.to_path_buf(),
                kind: ExplorerEntryKind::File,
                stamp: dummy_stamp(12),
                parent_identity: dummy_parent_identity(),
            })
        }

        fn mutate_explorer(
            &self,
            workspace: WorkspaceId,
            operation: ExplorerMutation,
        ) -> Result<ExplorerMutationResult, ExplorerMutationError> {
            if workspace != self.ws {
                return Err(ExplorerMutationError::WrongWorkspace);
            }
            self.calls.lock().unwrap().push(operation.clone());
            let change = match operation {
                ExplorerMutation::Create {
                    parent, name, kind, ..
                } => ExplorerChange::Created {
                    path: if parent.as_os_str().is_empty() {
                        PathBuf::from(name)
                    } else {
                        parent.join(name)
                    },
                    kind,
                    directory_identity: (kind == ExplorerEntryKind::Directory)
                        .then(dummy_parent_identity),
                },
                ExplorerMutation::Rename { target, name } => {
                    let parent = target.path.parent().unwrap_or(std::path::Path::new(""));
                    let to = if parent.as_os_str().is_empty() {
                        PathBuf::from(name)
                    } else {
                        parent.join(name)
                    };
                    ExplorerChange::Renamed {
                        from: target.path,
                        to,
                        kind: target.kind,
                    }
                }
                ExplorerMutation::Remove { target } => ExplorerChange::Removed {
                    path: target.path,
                    kind: target.kind,
                    recovery: PathBuf::from(".nexo-save-removed-1"),
                },
            };
            Ok(ExplorerMutationResult { workspace, change })
        }
    }

    #[test]
    fn validates_unicode_nested_folders_and_rejects_reserved_names() {
        let create_file = ExplorerDialogKind::CreateFile {
            parent: PathBuf::new(),
            parent_identity: dummy_parent_identity(),
        };
        assert_eq!(
            validate_explorer_input(&create_file, "índice-🚀.html").unwrap(),
            vec!["índice-🚀.html"]
        );
        assert!(validate_explorer_input(&create_file, "").is_err());
        assert!(validate_explorer_input(&create_file, "a/b.txt").is_err());
        assert!(validate_explorer_input(&create_file, "CON.txt").is_err());
        assert!(validate_explorer_input(&create_file, ".nexo-save-x").is_err());

        let create_dir = ExplorerDialogKind::CreateFolder {
            parent: PathBuf::from("src"),
            parent_identity: dummy_parent_identity(),
        };
        assert_eq!(
            validate_explorer_input(&create_dir, "assets/images").unwrap(),
            vec!["assets", "images"]
        );
        assert!(validate_explorer_input(&create_dir, "/abs").is_err());
    }

    #[test]
    fn dialog_state_initializes_rename_and_dispatches_remove() {
        let ws = WorkspaceId(42);
        let target = ExplorerTarget {
            workspace: ws,
            path: PathBuf::from("css/style.css"),
            kind: ExplorerEntryKind::File,
            stamp: dummy_stamp(12),
            parent_identity: dummy_parent_identity(),
        };
        let rename_dlg = ExplorerDialogState::new(ExplorerDialogKind::Rename {
            target: target.clone(),
        });
        assert_eq!(rename_dlg.input, "style.css");
        assert!(rename_dlg.is_text_input());

        let remove_dlg = ExplorerDialogState::new(ExplorerDialogKind::ConfirmRemove {
            target,
            affected_tabs: 1,
        });
        assert!(!remove_dlg.is_text_input());

        let fake = FakeMutations {
            ws,
            calls: Mutex::new(Vec::new()),
        };
        let res = execute_explorer_mutation_sync(&fake, ws, remove_dlg.kind, Vec::new()).unwrap();
        assert!(matches!(
            res.change,
            ExplorerChange::Removed { path, .. } if path == std::path::Path::new("css/style.css")
        ));
        assert_eq!(fake.calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn partial_nested_folder_creation_preserves_created_results_without_rollback() {
        struct FailSecondFolder {
            calls: Mutex<Vec<ExplorerMutation>>,
        }

        impl ExplorerMutations for FailSecondFolder {
            fn inspect_explorer_target(
                &self,
                _workspace: WorkspaceId,
                _path: &Path,
            ) -> Result<ExplorerTarget, ExplorerMutationError> {
                Err(ExplorerMutationError::NotFound)
            }

            fn mutate_explorer(
                &self,
                workspace: WorkspaceId,
                operation: ExplorerMutation,
            ) -> Result<ExplorerMutationResult, ExplorerMutationError> {
                self.calls.lock().unwrap().push(operation.clone());
                if let ExplorerMutation::Create {
                    parent, name, kind, ..
                } = operation
                {
                    if name == "fail_me" {
                        return Err(ExplorerMutationError::AlreadyExists);
                    }
                    let path = if parent.as_os_str().is_empty() {
                        PathBuf::from(name)
                    } else {
                        parent.join(name)
                    };
                    return Ok(ExplorerMutationResult {
                        workspace,
                        change: ExplorerChange::Created {
                            path,
                            kind,
                            directory_identity: Some(dummy_parent_identity()),
                        },
                    });
                }
                Err(ExplorerMutationError::UnsupportedEntry)
            }
        }

        let ws = WorkspaceId(7);
        let backend = FailSecondFolder {
            calls: Mutex::new(Vec::new()),
        };
        let outcome = execute_explorer_mutation_batch(
            &backend,
            ws,
            ExplorerDialogKind::CreateFolder {
                parent: PathBuf::new(),
                parent_identity: dummy_parent_identity(),
            },
            vec!["assets".into(), "fail_me".into()],
        );
        assert_eq!(outcome.created.len(), 1);
        assert!(matches!(
            &outcome.created[0].change,
            ExplorerChange::Created { path, .. } if path == Path::new("assets")
        ));
        assert_eq!(
            outcome.failed_path.as_deref(),
            Some(Path::new("assets/fail_me"))
        );
        assert_eq!(
            outcome.final_result,
            Err(ExplorerMutationError::AlreadyExists)
        );
        let err = outcome.final_result.as_ref().unwrap_err();
        let visible_msg = format_explorer_batch_error_message(&outcome, err);
        assert!(visible_msg.contains("assets"));
        assert!(visible_msg.contains("assets/fail_me"));
        assert!(visible_msg.contains("Ya existe"));
        // Must never emit a Remove/rollback call
        let calls = backend.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(
            calls
                .iter()
                .all(|op| matches!(op, ExplorerMutation::Create { .. }))
        );
    }

    #[test]
    fn lock_helper_protects_target_ancestors_and_descendants_without_exceptions() {
        let locked = vec![PathBuf::from("Árbol/sub")];
        assert!(locks_path(&locked, Path::new("Árbol/sub")));
        assert!(locks_path(&locked, Path::new("Árbol/sub/archivo.txt")));
        assert!(locks_path(&locked, Path::new("Árbol")));
        assert!(!locks_path(&locked, Path::new("Árbol/sub_otro")));
        assert!(!locks_path(&locked, Path::new("árbol/SUB/archivo.txt")));
        assert!(locks_path_or_case_ambiguous(
            &locked,
            Path::new("árbol/SUB/archivo.txt")
        ));
    }

    #[test]
    fn execute_batch_rejects_concurrent_source_replacement_and_ambiguous_tabs() {
        struct ReplacedSourceMutations {
            ws: WorkspaceId,
            live_stamp: ExplorerEntryStamp,
            live_path: PathBuf,
            mutate_calls: Mutex<usize>,
        }
        impl ExplorerMutations for ReplacedSourceMutations {
            fn inspect_explorer_target(
                &self,
                workspace: WorkspaceId,
                _path: &Path,
            ) -> Result<ExplorerTarget, ExplorerMutationError> {
                if workspace != self.ws {
                    return Err(ExplorerMutationError::WrongWorkspace);
                }
                Ok(ExplorerTarget {
                    workspace,
                    path: self.live_path.clone(),
                    kind: ExplorerEntryKind::File,
                    stamp: self.live_stamp.clone(),
                    parent_identity: dummy_parent_identity(),
                })
            }
            fn mutate_explorer(
                &self,
                _workspace: WorkspaceId,
                _operation: ExplorerMutation,
            ) -> Result<ExplorerMutationResult, ExplorerMutationError> {
                *self.mutate_calls.lock().unwrap() += 1;
                Err(ExplorerMutationError::UnsupportedEntry)
            }
        }

        let ws = WorkspaceId(9);
        let prepared = ExplorerTarget {
            workspace: ws,
            path: PathBuf::from("nota.txt"),
            kind: ExplorerEntryKind::File,
            stamp: dummy_stamp(10),
            parent_identity: dummy_parent_identity(),
        };
        let backend = ReplacedSourceMutations {
            ws,
            live_stamp: dummy_stamp(99),
            live_path: PathBuf::from("nota.txt"),
            mutate_calls: Mutex::new(0),
        };
        let res = execute_explorer_mutation_sync(
            &backend,
            ws,
            ExplorerDialogKind::Rename {
                target: prepared.clone(),
            },
            vec!["renombrado.txt".into()],
        );
        assert_eq!(res, Err(ExplorerMutationError::Conflict));
        assert_eq!(*backend.mutate_calls.lock().unwrap(), 0);

        let effective_mismatch = ReplacedSourceMutations {
            ws,
            live_stamp: dummy_stamp(10),
            live_path: PathBuf::from("NOTA.txt"),
            mutate_calls: Mutex::new(0),
        };
        let res2 = execute_explorer_mutation_sync(
            &effective_mismatch,
            ws,
            ExplorerDialogKind::ConfirmRemove {
                target: prepared,
                affected_tabs: 0,
            },
            vec![],
        );
        assert_eq!(res2, Err(ExplorerMutationError::Conflict));
        assert_eq!(*effective_mismatch.mutate_calls.lock().unwrap(), 0);

        // Conservative ambiguity rejection helper
        let mut mgr = TabManager::new();
        mgr.open_tab("nota.txt", Some(PathBuf::from("nota.txt")), None, false);
        assert!(check_ambiguous_explorer_paths(&mgr, Path::new("NOTA.txt")).is_some());
        assert!(check_ambiguous_explorer_paths(&mgr, Path::new("nota.txt")).is_none());
    }

    #[test]
    fn check_ambiguous_explorer_rename_excludes_only_exact_origin_and_descendants() {
        let mut mgr = TabManager::new();
        mgr.open_tab("nota.txt", Some(PathBuf::from("nota.txt")), None, false);
        // Case-only rename of the open file itself is allowed.
        assert!(
            check_ambiguous_explorer_rename(&mgr, Path::new("nota.txt"), Path::new("Nota.txt"))
                .is_none()
        );

        // An unrelated case-variant tab must still block the rename.
        let (upper_id, _) = mgr.open_tab("NOTA.txt", Some(PathBuf::from("NOTA.txt")), None, false);
        assert!(
            check_ambiguous_explorer_rename(&mgr, Path::new("nota.txt"), Path::new("Nota.txt"))
                .is_some()
        );
        mgr.force_close(upper_id);

        // Exact destination collision (Nota.txt already open) must also block.
        let (dest_id, _) = mgr.open_tab("Nota.txt", Some(PathBuf::from("Nota.txt")), None, false);
        assert!(
            check_ambiguous_explorer_rename(&mgr, Path::new("nota.txt"), Path::new("Nota.txt"))
                .is_some()
        );
        mgr.force_close(dest_id);

        // Pending open on an ambiguous sibling blocks rename.
        assert!(mgr.begin_open(Path::new("NOTA.txt")).is_some());
        assert!(
            check_ambiguous_explorer_rename(&mgr, Path::new("nota.txt"), Path::new("Nota.txt"))
                .is_some()
        );
        mgr.cancel_pending_open(Path::new("NOTA.txt"));

        // Folder case-only rename allows exact descendants of `from`, but blocks `SRC/other.rs`.
        let mut folder_mgr = TabManager::new();
        folder_mgr.open_tab("main.rs", Some(PathBuf::from("src/main.rs")), None, false);
        folder_mgr.open_tab(
            "util.rs",
            Some(PathBuf::from("src/sub/util.rs")),
            None,
            false,
        );
        assert!(
            check_ambiguous_explorer_rename(&folder_mgr, Path::new("src"), Path::new("Src"))
                .is_none()
        );
        folder_mgr.open_tab("other.rs", Some(PathBuf::from("SRC/other.rs")), None, false);
        assert!(
            check_ambiguous_explorer_rename(&folder_mgr, Path::new("src"), Path::new("Src"))
                .is_some()
        );
    }
}
