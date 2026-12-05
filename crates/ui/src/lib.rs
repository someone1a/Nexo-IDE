//! Native GPUI user interface for Nexo IDE.
//!
//! Organized around the visual specification in `docs/ui-design.md`:
//! - `theme`: semantic design tokens (`Nexo Obsidian`, `Nexo Daylight`, `Nexo High Contrast`).
//! - `assets`: original embedded SVG iconography via `gpui::AssetSource`.
//! - `shell`: pure layout, resize constraints, responsive collapse, and `FocusZone` state machine.
//! - `gpui_shell`: native GPUI window and shell renderer.

pub mod assets;
pub mod gpui_shell;
pub mod shell;
pub mod theme;
