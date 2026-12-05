//! Application composition for restoring a workspace session.

#[cfg(all(feature = "desktop", target_os = "windows"))]
pub mod desktop;

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use nexo_editor_core::EditHistory;
use nexo_settings::{Preferences, Session};
use nexo_workspace::{OpenedFile, SaveError, WorkspaceFiles};

pub struct RestoredTabs<'workspace> {
    pub tabs: Vec<(PathBuf, OpenedFile<'workspace>)>,
    pub active_tab: Option<usize>,
    pub skipped: Vec<PathBuf>,
}

pub struct RestoredSession<'workspace> {
    pub preferences: Preferences,
    pub restored: RestoredTabs<'workspace>,
    pub diagnostic: Option<io::Error>,
}

pub fn restore_session<'workspace>(
    workspace: &'workspace WorkspaceFiles,
    state_path: &Path,
) -> RestoredSession<'workspace> {
    let (state, diagnostic) = nexo_settings::load(state_path);
    RestoredSession {
        preferences: state.preferences,
        restored: restore_tabs(workspace, &state.session),
        diagnostic,
    }
}

fn restore_tabs<'workspace>(
    workspace: &'workspace WorkspaceFiles,
    session: &Session,
) -> RestoredTabs<'workspace> {
    let mut result = RestoredTabs {
        tabs: Vec::new(),
        active_tab: None,
        skipped: Vec::new(),
    };
    let mut seen = HashSet::new();
    let mut remaining_bytes = 64 * 1024 * 1024;
    for (index, path) in session.tabs.iter().enumerate() {
        if result.tabs.len() == 64 || remaining_bytes == 0 || !seen.insert(path) {
            result.skipped.push(path.clone());
            continue;
        }
        match workspace.read(path) {
            Ok(file) if file.text().len() <= remaining_bytes => {
                remaining_bytes -= file.text().len();
                if session.active_tab == Some(index) {
                    result.active_tab = Some(result.tabs.len());
                }
                result.tabs.push((path.clone(), file));
            }
            _ => result.skipped.push(path.clone()),
        }
    }
    if result.active_tab.is_none() && !result.tabs.is_empty() {
        result.active_tab = Some(0);
    }
    result
}

/// Persist precisely this editor revision. A disk error preserves the live buffer,
/// its dirty status and the recovery path carried by the workspace error.
pub fn save_document(
    file: &mut OpenedFile<'_>,
    history: &mut EditHistory,
) -> Result<PathBuf, SaveError> {
    let revision = history.revision();
    let mut bytes = Vec::with_capacity(history.buffer().len_bytes());
    history
        .buffer()
        .write_to(&mut bytes)
        .expect("Vec writes are infallible");
    let text = String::from_utf8(bytes).expect("the document buffer stores UTF-8");
    let recovery = file.save(text)?;
    history.mark_saved(revision).map_err(|cause| SaveError {
        cause,
        recovery: Some(recovery.clone()),
    })?;
    Ok(recovery)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_settings::State;
    use std::fs;

    #[test]
    fn preserves_dirty_edits_on_disk_conflict_and_reports_recovery_on_success() {
        use nexo_editor_core::DocumentBuffer;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        fs::write(&path, "base").unwrap();
        let workspace = WorkspaceFiles::open(root.path()).unwrap();
        let mut file = workspace.read(Path::new("file")).unwrap();
        let mut history = EditHistory::new(DocumentBuffer::new("base"));
        history
            .apply_transaction(
                history.revision(),
                &[nexo_contracts::Edit {
                    range: nexo_contracts::TextRange(0..4),
                    replacement: "edit".into(),
                }],
            )
            .unwrap();

        fs::write(&path, "other").unwrap();
        let revision = history.revision();
        assert_eq!(
            save_document(&mut file, &mut history).unwrap_err().cause,
            nexo_contracts::ServiceError::ExternalModification
        );
        assert!(history.is_dirty());
        assert_eq!(history.revision(), revision);
        assert_eq!(fs::read_to_string(&path).unwrap(), "other");

        fs::write(&path, "base").unwrap();
        let recovery = save_document(&mut file, &mut history).unwrap();
        assert!(!history.is_dirty());
        assert_eq!(fs::read_to_string(&path).unwrap(), "edit");
        assert_eq!(
            fs::read_to_string(root.path().join(recovery)).unwrap(),
            "base"
        );
    }

    #[test]
    fn restores_readable_tabs_and_remaps_focus_after_skips() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("a"), "first").unwrap();
        fs::write(root.path().join("b"), "second").unwrap();
        let state_path = root.path().join("session.json");
        nexo_settings::save(
            &state_path,
            &State {
                preferences: Preferences::default(),
                session: Session {
                    tabs: vec![
                        "a".into(),
                        "../outside".into(),
                        "missing".into(),
                        "b".into(),
                    ],
                    active_tab: Some(3),
                },
            },
        )
        .unwrap();
        let workspace = WorkspaceFiles::open(root.path()).unwrap();
        let result = restore_session(&workspace, &state_path);
        assert!(result.diagnostic.is_none());
        assert_eq!(result.restored.active_tab, Some(1));
        assert_eq!(result.restored.tabs[1].1.text(), "second");
        assert_eq!(
            result.restored.skipped,
            [PathBuf::from("../outside"), PathBuf::from("missing")]
        );
    }
}
