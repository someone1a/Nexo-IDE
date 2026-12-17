//! Native GPUI user interface for Nexo IDE.
//!
//! Organized around the visual specification in `docs/ui-design.md`:
//! - `theme`: semantic design tokens (`Nexo Obsidian`, `Nexo Daylight`, `Nexo High Contrast`).
//! - `assets`: original embedded SVG iconography via `gpui::AssetSource`.
//! - `shell`: pure layout, resize constraints, responsive collapse, and `FocusZone` state machine.
//! - `editor`: pure editor view-model backed by `nexo-editor-core` (`DocumentBuffer`, `EditHistory`).
//! - `explorer`: workspace file tree, `.nexo-save-*` safe recovery state, and `WorkspaceBackend`.
//! - `tabs`: multi-tab document lifecycle, dirty confirmation, conflict and recovery states.
//! - `palette`: command palette (`Ctrl+Shift+P`/`F1`) and Quick Open (`Ctrl+P`) state/ranking.
//! - `gpui_editor`: virtualized GPUI multi-line editor view with selection, IME, and scroll.
//! - `gpui_shell`: native GPUI window and shell renderer.

pub mod assets;
pub mod editor;
pub mod emmet;
pub mod emmet_popup_ui;
pub mod explorer;
pub mod explorer_mutations_ui;
pub mod formatter_ui;
pub mod gpui_editor;
pub mod gpui_shell;
pub mod gpui_terminal;
pub mod live_server_ui;
pub mod palette;
pub mod path_completion_ui;
pub mod recent_ui;
pub mod search;
pub mod shell;
pub mod syntax;
pub mod tabs;
pub mod terminal;
pub mod text_input;
pub mod theme;
pub mod web_editing;
