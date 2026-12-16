//! Command palette (`Ctrl+Shift+P` / `F1`), Quick Open (`Ctrl+P`), and safe workspace switch
//! state for Nexo IDE (`A-013`).

use std::path::PathBuf;

use crate::explorer::normalize_rel_display;
use crate::tabs::TabId;
use crate::theme::ThemeId;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PaletteMode {
    #[default]
    Closed,
    QuickOpen,
    CommandPalette,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdeCommandId {
    OpenFolder,
    SaveActiveFile,
    CloseActiveTab,
    ReloadActiveFile,
    QuickOpen,
    RefreshExplorer,
    ToggleRecoveryList,
    TogglePrimarySidebar,
    ToggleBottomPanel,
    ToggleSecondarySidebar,
    ResetSplitters,
    FocusNextZone,
    NextDocumentTab,
    PrevDocumentTab,
    CycleTheme,
    SetTheme(ThemeId),
    NextConflictTab,
    FormatDocument,
    CycleFormatProvider,
    ToggleFormatOnSave,
    LiveServerToggle,
    LiveServerStop,
    LiveServerOpenBrowser,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IdeCommandSpec {
    pub id: IdeCommandId,
    pub category: &'static str,
    pub label: &'static str,
    pub shortcut: &'static str,
}

pub const IDE_COMMANDS: &[IdeCommandSpec] = &[
    IdeCommandSpec {
        id: IdeCommandId::OpenFolder,
        category: "Archivo",
        label: "Abrir carpeta de workspace…",
        shortcut: "Ctrl+O",
    },
    IdeCommandSpec {
        id: IdeCommandId::SaveActiveFile,
        category: "Archivo",
        label: "Guardar documento activo",
        shortcut: "Ctrl+S",
    },
    IdeCommandSpec {
        id: IdeCommandId::CloseActiveTab,
        category: "Archivo",
        label: "Cerrar pestaña activa",
        shortcut: "Ctrl+W",
    },
    IdeCommandSpec {
        id: IdeCommandId::ReloadActiveFile,
        category: "Archivo",
        label: "Recargar documento desde disco",
        shortcut: "",
    },
    IdeCommandSpec {
        id: IdeCommandId::QuickOpen,
        category: "Navegación",
        label: "Ir a archivo (Quick Open)…",
        shortcut: "Ctrl+P",
    },
    IdeCommandSpec {
        id: IdeCommandId::RefreshExplorer,
        category: "Explorador",
        label: "Actualizar árbol de archivos",
        shortcut: "",
    },
    IdeCommandSpec {
        id: IdeCommandId::ToggleRecoveryList,
        category: "Explorador",
        label: "Mostrar u ocultar recuperaciones (.nexo-save-*)",
        shortcut: "",
    },
    IdeCommandSpec {
        id: IdeCommandId::TogglePrimarySidebar,
        category: "Ver",
        label: "Alternar panel lateral izquierdo",
        shortcut: "Ctrl+B",
    },
    IdeCommandSpec {
        id: IdeCommandId::ToggleBottomPanel,
        category: "Ver",
        label: "Alternar panel inferior",
        shortcut: "Ctrl+J",
    },
    IdeCommandSpec {
        id: IdeCommandId::ToggleSecondarySidebar,
        category: "Ver",
        label: "Alternar panel secundario (IA)",
        shortcut: "Ctrl+Alt+B",
    },
    IdeCommandSpec {
        id: IdeCommandId::ResetSplitters,
        category: "Ver",
        label: "Restablecer divisores de paneles",
        shortcut: "Ctrl+Alt+0",
    },
    IdeCommandSpec {
        id: IdeCommandId::FocusNextZone,
        category: "Ver",
        label: "Cambiar a siguiente zona de foco",
        shortcut: "F6",
    },
    IdeCommandSpec {
        id: IdeCommandId::NextDocumentTab,
        category: "Editor",
        label: "Siguiente pestaña",
        shortcut: "Ctrl+Tab",
    },
    IdeCommandSpec {
        id: IdeCommandId::PrevDocumentTab,
        category: "Editor",
        label: "Pestaña anterior",
        shortcut: "Ctrl+Shift+Tab",
    },
    IdeCommandSpec {
        id: IdeCommandId::NextConflictTab,
        category: "Conflictos",
        label: "Ir al siguiente conflicto o error",
        shortcut: "",
    },
    IdeCommandSpec {
        id: IdeCommandId::CycleTheme,
        category: "Tema",
        label: "Alternar siguiente tema visual",
        shortcut: "Ctrl+Shift+T",
    },
    IdeCommandSpec {
        id: IdeCommandId::SetTheme(ThemeId::Obsidian),
        category: "Tema",
        label: "Usar tema Nexo Obsidian",
        shortcut: "",
    },
    IdeCommandSpec {
        id: IdeCommandId::SetTheme(ThemeId::Daylight),
        category: "Tema",
        label: "Usar tema Nexo Daylight",
        shortcut: "",
    },
    IdeCommandSpec {
        id: IdeCommandId::SetTheme(ThemeId::HighContrast),
        category: "Tema",
        label: "Usar tema Nexo High Contrast",
        shortcut: "",
    },
    IdeCommandSpec {
        id: IdeCommandId::FormatDocument,
        category: "Formato",
        label: "Dar formato al documento",
        shortcut: "Shift+Alt+F",
    },
    IdeCommandSpec {
        id: IdeCommandId::CycleFormatProvider,
        category: "Formato",
        label: "Cambiar proveedor de formato (Prettier / Biome)",
        shortcut: "",
    },
    IdeCommandSpec {
        id: IdeCommandId::ToggleFormatOnSave,
        category: "Formato",
        label: "Alternar Format on Save",
        shortcut: "",
    },
    IdeCommandSpec {
        id: IdeCommandId::LiveServerToggle,
        category: "Live Server",
        label: "Live Server: Go Live / Detener servidor",
        shortcut: "Ctrl+Alt+L",
    },
    IdeCommandSpec {
        id: IdeCommandId::LiveServerOpenBrowser,
        category: "Live Server",
        label: "Live Server: Abrir vista previa en navegador",
        shortcut: "",
    },
    IdeCommandSpec {
        id: IdeCommandId::LiveServerStop,
        category: "Live Server",
        label: "Live Server: Detener",
        shortcut: "",
    },
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PaletteEntry {
    File {
        relative_path: PathBuf,
        display_name: String,
        display_path: String,
        is_open: bool,
    },
    Command {
        spec: IdeCommandSpec,
    },
}

#[derive(Clone, Debug, Default)]
pub struct PaletteState {
    pub mode: PaletteMode,
    pub query: String,
    pub selected: usize,
}

impl PaletteState {
    pub fn is_open(&self) -> bool {
        self.mode != PaletteMode::Closed
    }

    pub fn open(&mut self, mode: PaletteMode) {
        self.mode = mode;
        self.query.clear();
        self.selected = 0;
    }

    pub fn close(&mut self) {
        self.mode = PaletteMode::Closed;
        self.query.clear();
        self.selected = 0;
    }

    pub fn push_str(&mut self, text: &str) {
        if self.mode == PaletteMode::QuickOpen && self.query.is_empty() && text.starts_with('>') {
            self.mode = PaletteMode::CommandPalette;
            let trimmed = text.trim_start_matches('>').trim_start();
            self.query.push_str(trimmed);
        } else {
            self.query.push_str(text);
        }
        self.selected = 0;
    }

    pub fn backspace(&mut self) {
        self.query.pop();
        self.selected = 0;
    }

    pub fn move_selection(&mut self, delta: isize, total: usize) {
        if total == 0 {
            self.selected = 0;
            return;
        }
        let current = self.selected.min(total - 1) as isize;
        let next = (current + delta).clamp(0, (total - 1) as isize) as usize;
        self.selected = next;
    }

    pub fn clamp_selection(&mut self, total: usize) {
        if total == 0 {
            self.selected = 0;
        } else if self.selected >= total {
            self.selected = total - 1;
        }
    }

    pub fn filtered_entries(
        &self,
        workspace_files: &[PathBuf],
        open_paths: &[PathBuf],
        has_workspace: bool,
    ) -> Vec<PaletteEntry> {
        const MAX_RESULTS: usize = 40;

        match self.mode {
            PaletteMode::Closed => Vec::new(),
            PaletteMode::CommandPalette => {
                let raw_query = self.query.trim_start_matches('>').trim();
                let mut scored: Vec<(i32, IdeCommandSpec)> = IDE_COMMANDS
                    .iter()
                    .copied()
                    .filter(|spec| {
                        // Keeping OpenFolder and theme/view commands always discoverable,
                        // while file/save actions stay available cleanly too.
                        let _ = has_workspace;
                        !spec.label.is_empty()
                    })
                    .filter_map(|spec| {
                        let haystack = format!("{} {}", spec.category, spec.label);
                        match_score(raw_query, &haystack, spec.label).map(|score| (score, spec))
                    })
                    .collect();
                scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.label.cmp(b.1.label)));
                scored
                    .into_iter()
                    .take(MAX_RESULTS)
                    .map(|(_, spec)| PaletteEntry::Command { spec })
                    .collect()
            }
            PaletteMode::QuickOpen => {
                let query = self.query.trim();
                let mut seen = Vec::<PathBuf>::with_capacity(workspace_files.len());
                for p in open_paths {
                    if !seen.contains(p) {
                        seen.push(p.clone());
                    }
                }
                for p in workspace_files {
                    if !seen.contains(p) {
                        seen.push(p.clone());
                    }
                }

                let mut scored: Vec<(i32, bool, PathBuf, String, String)> = seen
                    .into_iter()
                    .filter_map(|rel| {
                        let display_path = normalize_rel_display(&rel);
                        let display_name = rel
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| display_path.clone());
                        let is_open = open_paths.contains(&rel);
                        let mut score = match_score(query, &display_path, &display_name)?;
                        if is_open {
                            score += 40;
                        }
                        Some((score, is_open, rel, display_name, display_path))
                    })
                    .collect();

                scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.4.cmp(&b.4)));
                scored
                    .into_iter()
                    .take(MAX_RESULTS)
                    .map(|(_, is_open, relative_path, display_name, display_path)| {
                        PaletteEntry::File {
                            relative_path,
                            display_name,
                            display_path,
                            is_open,
                        }
                    })
                    .collect()
            }
        }
    }
}

/// Pending confirmation before switching to another workspace when unsaved tabs exist.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceSwitchPrompt {
    pub target_dir: PathBuf,
    pub dirty_titles: Vec<String>,
    pub saving_tabs: Vec<TabId>,
}

/// Scores case-insensitive query against a full candidate string and leaf name.
pub fn match_score(query: &str, full_text: &str, leaf_name: &str) -> Option<i32> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Some(0);
    }

    let full_lower = full_text.to_ascii_lowercase();
    let leaf_lower = leaf_name.to_ascii_lowercase();

    if leaf_lower == q {
        return Some(10_000);
    }
    if leaf_lower.starts_with(&q) {
        return Some(5_000 - leaf_lower.len() as i32);
    }
    if let Some(pos) = leaf_lower.find(&q) {
        return Some(3_000 - (pos as i32 * 4) - leaf_lower.len() as i32);
    }
    if let Some(pos) = full_lower.find(&q) {
        return Some(1_500 - (pos as i32 * 2) - full_lower.len() as i32);
    }

    // Subsequence fallback across full path
    let mut score = 200i32;
    let mut last_idx: Option<usize> = None;
    let chars: Vec<char> = full_lower.chars().collect();
    let mut search_from = 0usize;
    for qc in q.chars() {
        let mut found = None;
        for (idx, &ch) in chars.iter().enumerate().skip(search_from) {
            if ch == qc {
                found = Some(idx);
                break;
            }
        }
        let idx = found?;
        if let Some(prev) = last_idx
            && idx == prev + 1
        {
            score += 12;
        } else {
            score -= 2;
        }
        last_idx = Some(idx);
        search_from = idx + 1;
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_open_prioritizes_leaf_matches_and_open_tabs() {
        let mut palette = PaletteState::default();
        palette.open(PaletteMode::QuickOpen);
        palette.push_str("editor");

        let files = vec![
            PathBuf::from("docs/editor-notes/plan.md"),
            PathBuf::from("src/editor.rs"),
            PathBuf::from("src/main.rs"),
        ];
        let entries = palette.filtered_entries(&files, &[PathBuf::from("src/main.rs")], true);
        assert_eq!(entries.len(), 2);
        match &entries[0] {
            PaletteEntry::File { display_path, .. } => assert_eq!(display_path, "src/editor.rs"),
            _ => panic!("expected file entry"),
        }
    }

    #[test]
    fn quick_open_typing_greater_than_switches_to_command_palette() {
        let mut palette = PaletteState::default();
        palette.open(PaletteMode::QuickOpen);
        palette.push_str(">");
        assert_eq!(palette.mode, PaletteMode::CommandPalette);

        palette.push_str("carpeta");
        let entries = palette.filtered_entries(&[], &[], false);
        assert!(entries.iter().any(|entry| matches!(
            entry,
            PaletteEntry::Command {
                spec: IdeCommandSpec {
                    id: IdeCommandId::OpenFolder,
                    ..
                }
            }
        )));
    }

    #[test]
    fn command_palette_filters_themes_and_clamps_navigation() {
        let mut palette = PaletteState::default();
        palette.open(PaletteMode::CommandPalette);
        palette.push_str("Daylight");

        let entries = palette.filtered_entries(&[], &[], true);
        assert_eq!(entries.len(), 1);
        assert!(matches!(
            entries[0],
            PaletteEntry::Command {
                spec: IdeCommandSpec {
                    id: IdeCommandId::SetTheme(ThemeId::Daylight),
                    ..
                }
            }
        ));

        palette.move_selection(5, entries.len());
        assert_eq!(palette.selected, 0);
        assert_eq!(ThemeId::from_slug("nexo-daylight"), Some(ThemeId::Daylight));
        assert_eq!(ThemeId::from_slug("unknown"), None);
    }
}
