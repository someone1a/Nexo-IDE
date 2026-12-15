//! Native GPUI formatter UI coordinator, provider selection, typed approval state, and
//! stale-revision protection (`A-024`) over `nexo_contracts::formatter::FormatterService`.

use std::path::PathBuf;

use nexo_contracts::formatter::{
    FormatError, FormatProviderId, FormatVersion, FormatterApproval, FormatterInstallation,
};
use nexo_contracts::{DocumentId, Revision, WorkspaceId};

use crate::tabs::TabId;

pub fn provider_label(provider: FormatProviderId) -> &'static str {
    match provider {
        FormatProviderId::Prettier => "Prettier",
        FormatProviderId::Biome => "Biome",
    }
}

pub fn describe_format_error(err: &FormatError) -> String {
    match err {
        FormatError::Busy => "Ya hay una operación de formato en curso.".into(),
        FormatError::Cancelled => "Formato cancelado antes de completarse.".into(),
        FormatError::Timeout => "El formateador superó el tiempo máximo de espera.".into(),
        FormatError::Stale => {
            "El documento cambió mientras se formateaba; resultado descartado.".into()
        }
        FormatError::UnsupportedLanguage => {
            "Lenguaje no soportado por el formateador activo (usa HTML, Angular, CSS, JS o TS)."
                .into()
        }
        FormatError::UntrustedLocation => {
            "Ubicación del proveedor o workspace fuera de rutas confiables.".into()
        }
        FormatError::ApprovalRequired => {
            "El proveedor requiere inspección y aprobación explícita antes de ejecutarse.".into()
        }
        FormatError::UnsupportedLineEndings => {
            "Finales de línea no compatibles para formato seguro.".into()
        }
        FormatError::Limit => "El documento o la salida exceden el límite permitido.".into(),
        FormatError::InvalidOutput => "El formateador devolvió salida UTF-8 inválida.".into(),
        FormatError::ProviderFailed(Some(code)) => {
            format!("El proveedor de formato terminó con código {code}.")
        }
        FormatError::ProviderFailed(None) => "El proveedor de formato falló al ejecutarse.".into(),
        FormatError::Io(kind) => format!("Error de E/S al ejecutar el formateador: {kind:?}."),
    }
}

pub fn format_sha256_hex(sha256: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in sha256 {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingFormatJob {
    pub tab_id: TabId,
    pub workspace_epoch: u64,
    pub version: FormatVersion,
    pub provider: FormatProviderId,
    pub save_after: bool,
    pub close_after_save: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FormatterApprovalStage {
    Configure,
    Inspecting,
    Proposal(FormatterApproval),
    Approving,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormatterApprovalModal {
    pub seq: u64,
    pub workspace_epoch: u64,
    pub provider: FormatProviderId,
    pub workspace_root: Option<PathBuf>,
    pub stage: FormatterApprovalStage,
    pub error: Option<String>,
    pub node_path: String,
    pub cli_path: String,
    pub package_path: String,
    pub biome_path: String,
    pub version_input: String,
}

impl FormatterApprovalModal {
    pub fn build_installation(&self) -> Result<(FormatterInstallation, String), String> {
        let version = self.version_input.trim().to_string();
        if version.is_empty() {
            return Err("Indica la versión del proveedor (p. ej. 3.6.2 o 2.6.9).".into());
        }
        match self.provider {
            FormatProviderId::Prettier => {
                let node = self.node_path.trim();
                let cli = self.cli_path.trim();
                let pkg = self.package_path.trim();
                if node.is_empty() || cli.is_empty() || pkg.is_empty() {
                    return Err("Indica las rutas de Node, CLI de Prettier y package.json.".into());
                }
                Ok((
                    FormatterInstallation::Prettier {
                        node: PathBuf::from(node),
                        cli: PathBuf::from(cli),
                        package: PathBuf::from(pkg),
                    },
                    version,
                ))
            }
            FormatProviderId::Biome => {
                let exe = self.biome_path.trim();
                if exe.is_empty() {
                    return Err("Indica la ruta del ejecutable de Biome.".into());
                }
                Ok((
                    FormatterInstallation::Biome {
                        executable: PathBuf::from(exe),
                    },
                    version,
                ))
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct FormatterUiState {
    pub provider: FormatProviderId,
    pub format_on_save: bool,
    pub next_request_id: u64,
    pub pending: Option<PendingFormatJob>,
    pub last_error: Option<String>,
    pub last_status: Option<String>,
    pub approval_seq: u64,
    pub approval_modal: Option<FormatterApprovalModal>,
}

impl Default for FormatterUiState {
    fn default() -> Self {
        Self {
            provider: FormatProviderId::Prettier,
            format_on_save: false,
            next_request_id: 0,
            pending: None,
            last_error: None,
            last_status: None,
            approval_seq: 0,
            approval_modal: None,
        }
    }
}

impl FormatterUiState {
    pub fn is_formatting(&self) -> bool {
        self.pending.is_some()
    }

    pub fn toggle_provider(&mut self) -> FormatProviderId {
        self.provider = match self.provider {
            FormatProviderId::Prettier => FormatProviderId::Biome,
            FormatProviderId::Biome => FormatProviderId::Prettier,
        };
        self.provider
    }

    pub fn set_provider(&mut self, provider: FormatProviderId) {
        self.provider = provider;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn begin_request(
        &mut self,
        tab_id: TabId,
        workspace_epoch: u64,
        workspace: Option<WorkspaceId>,
        generation: u64,
        revision: Revision,
        save_after: bool,
        close_after_save: bool,
    ) -> Result<PendingFormatJob, FormatError> {
        if self.pending.is_some() {
            return Err(FormatError::Busy);
        }
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        let version = FormatVersion {
            workspace,
            document: DocumentId(tab_id.0),
            generation,
            revision,
            request_id: self.next_request_id,
        };
        let job = PendingFormatJob {
            tab_id,
            workspace_epoch,
            version,
            provider: self.provider,
            save_after,
            close_after_save,
        };
        self.pending = Some(job.clone());
        self.last_error = None;
        Ok(job)
    }

    pub fn cancel_for_workspace_switch(&mut self) {
        self.pending = None;
        self.approval_seq = self.approval_seq.wrapping_add(1);
        self.approval_modal = None;
        self.last_error = None;
        self.last_status = None;
    }

    pub fn is_job_current(&self, job: &PendingFormatJob, workspace_epoch: u64) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p == job && p.workspace_epoch == workspace_epoch)
    }

    pub fn finish_job(&mut self, job: &PendingFormatJob, workspace_epoch: u64) -> bool {
        if !self.is_job_current(job, workspace_epoch) {
            return false;
        }
        self.pending = None;
        true
    }

    pub fn open_approval_modal(
        &mut self,
        provider: FormatProviderId,
        workspace_epoch: u64,
        workspace_root: Option<PathBuf>,
    ) -> u64 {
        self.approval_seq = self.approval_seq.wrapping_add(1);
        self.approval_modal = Some(FormatterApprovalModal {
            seq: self.approval_seq,
            workspace_epoch,
            provider,
            workspace_root,
            stage: FormatterApprovalStage::Configure,
            error: None,
            node_path: String::new(),
            cli_path: String::new(),
            package_path: String::new(),
            biome_path: String::new(),
            version_input: if provider == FormatProviderId::Prettier {
                "3.6.2".into()
            } else {
                "2.6.9".into()
            },
        });
        self.approval_seq
    }

    pub fn begin_inspect(
        &mut self,
        workspace_epoch: u64,
    ) -> Option<(u64, FormatterInstallation, String, Option<PathBuf>)> {
        let modal = self.approval_modal.as_mut()?;
        if modal.workspace_epoch != workspace_epoch {
            return None;
        }
        match modal.build_installation() {
            Ok((installation, version)) => {
                self.approval_seq = self.approval_seq.wrapping_add(1);
                modal.seq = self.approval_seq;
                modal.stage = FormatterApprovalStage::Inspecting;
                modal.error = None;
                Some((
                    modal.seq,
                    installation,
                    version,
                    modal.workspace_root.clone(),
                ))
            }
            Err(msg) => {
                modal.error = Some(msg);
                None
            }
        }
    }

    pub fn accept_inspect_result(
        &mut self,
        seq: u64,
        workspace_epoch: u64,
        result: Result<FormatterApproval, FormatError>,
    ) -> bool {
        let Some(modal) = self.approval_modal.as_mut() else {
            return false;
        };
        if modal.seq != seq || modal.workspace_epoch != workspace_epoch {
            return false;
        }
        match result {
            Ok(approval) => {
                modal.stage = FormatterApprovalStage::Proposal(approval);
                modal.error = None;
            }
            Err(err) => {
                modal.stage = FormatterApprovalStage::Configure;
                modal.error = Some(describe_format_error(&err));
            }
        }
        true
    }

    pub fn begin_approve(
        &mut self,
        workspace_epoch: u64,
    ) -> Option<(u64, FormatterApproval, Option<PathBuf>)> {
        let modal = self.approval_modal.as_mut()?;
        if modal.workspace_epoch != workspace_epoch {
            return None;
        }
        let FormatterApprovalStage::Proposal(proposal) = &modal.stage else {
            return None;
        };
        let approval = proposal.clone();
        self.approval_seq = self.approval_seq.wrapping_add(1);
        modal.seq = self.approval_seq;
        modal.stage = FormatterApprovalStage::Approving;
        modal.error = None;
        Some((modal.seq, approval, modal.workspace_root.clone()))
    }

    pub fn finish_approve_result(
        &mut self,
        seq: u64,
        workspace_epoch: u64,
        result: Result<(), FormatError>,
    ) -> bool {
        let Some(modal) = self.approval_modal.as_mut() else {
            return false;
        };
        if modal.seq != seq || modal.workspace_epoch != workspace_epoch {
            return false;
        }
        match result {
            Ok(()) => {
                let label = provider_label(modal.provider);
                self.approval_modal = None;
                self.last_error = None;
                self.last_status = Some(format!("{label} aprobado para este entorno."));
            }
            Err(err) => {
                modal.stage = FormatterApprovalStage::Configure;
                modal.error = Some(describe_format_error(&err));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::EditorModel;
    use nexo_contracts::{Edit, TextRange};

    #[test]
    fn rejects_concurrent_format_and_discards_stale_completion() {
        let mut ui = FormatterUiState::default();
        let job = ui
            .begin_request(
                TabId(1),
                1,
                Some(WorkspaceId(7)),
                3,
                Revision(5),
                false,
                false,
            )
            .unwrap();
        assert!(ui.is_formatting());
        assert_eq!(
            ui.begin_request(
                TabId(1),
                1,
                Some(WorkspaceId(7)),
                3,
                Revision(5),
                false,
                false
            ),
            Err(FormatError::Busy)
        );

        // Switching workspace invalidates in-flight completion.
        ui.cancel_for_workspace_switch();
        assert!(!ui.is_formatting());
        assert!(!ui.finish_job(&job, 2));
    }

    #[test]
    fn approval_modal_rejects_stale_proposals_and_formats_sha256() {
        let mut ui = FormatterUiState::default();
        let _open_seq = ui.open_approval_modal(FormatProviderId::Biome, 1, None);
        ui.approval_modal.as_mut().unwrap().biome_path = "C:\\tools\\biome.exe".into();
        let (inspect_seq, _, _, _) = ui.begin_inspect(1).unwrap();

        let approval = FormatterApproval {
            installation: FormatterInstallation::Biome {
                executable: PathBuf::from("C:\\tools\\biome.exe"),
            },
            version: "2.6.9".into(),
            sha256: [0xAB; 32],
        };
        // Stale inspect sequence must be ignored.
        assert!(!ui.accept_inspect_result(inspect_seq + 99, 1, Ok(approval.clone())));
        assert!(ui.accept_inspect_result(inspect_seq, 1, Ok(approval)));
        assert_eq!(format_sha256_hex(&[0xAB; 32]).len(), 64);

        let (approve_seq, record, _) = ui.begin_approve(1).unwrap();
        assert_eq!(record.version, "2.6.9");
        assert!(ui.finish_approve_result(approve_seq, 1, Ok(())));
        assert!(ui.approval_modal.is_none());
    }

    #[test]
    fn atomic_format_edit_preserves_cursor_line_col_ime_guard_and_single_undo() {
        let original = "const  a=1;\n  const café =  2;\n";
        let formatted = "const a = 1;\nconst café = 2;\n";
        let mut model = EditorModel::from_text(original);
        // Place cursor at `café` on line 2 (`line_idx = 1`).
        let cafe_pos = original.find("café").unwrap();
        model.set_cursor_byte(cafe_pos, false);
        let rev0 = model.revision();

        let edit = Edit {
            range: TextRange(0..original.len()),
            replacement: formatted.to_string(),
        };
        assert!(model.apply_format_edit(rev0, edit).unwrap());
        assert_eq!(model.text(), formatted);
        let (ln, _) = model.cursor_display_coords();
        assert_eq!(ln, 2);
        assert!(model.text().is_char_boundary(model.selection_range().start));

        // Single undo restores pre-formatted buffer completely.
        assert!(model.undo().unwrap());
        assert_eq!(model.text(), original);
    }

    #[test]
    fn format_edit_rejects_active_ime_composition_and_stale_revision() {
        let mut model = EditorModel::from_text("const x=1;\n");
        let rev0 = model.revision();
        model.replace_range_bytes(0..0, " ").unwrap();
        let stale_edit = Edit {
            range: TextRange(0..model.len_bytes()),
            replacement: "const x = 1;\n".into(),
        };
        assert!(matches!(
            model.apply_format_edit(rev0, stale_edit),
            Err(nexo_contracts::ServiceError::StaleRevision { .. })
        ));

        let mut ime_model = EditorModel::from_text("const x=1;\n");
        ime_model
            .replace_and_mark_text_utf16(None, "漢", None)
            .unwrap();
        let ime_rev = ime_model.revision();
        let ime_edit = Edit {
            range: TextRange(0..ime_model.len_bytes()),
            replacement: "const x = 1;\n".into(),
        };
        assert_eq!(
            ime_model.apply_format_edit(ime_rev, ime_edit),
            Err(nexo_contracts::ServiceError::Cancelled)
        );
    }
}
