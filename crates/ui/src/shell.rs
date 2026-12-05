//! Pure shell layout, splitter resizing, responsive collapse, and keyboard focus state.

use crate::theme::ThemeId;

pub const TITLE_BAR_HEIGHT: f32 = 34.0;
pub const ACTIVITY_RAIL_WIDTH: f32 = 44.0;
pub const STATUS_BAR_HEIGHT: f32 = 24.0;
pub const SPLITTER_HIT_PX: f32 = 4.0;

pub const DEFAULT_PRIMARY_WIDTH: f32 = 260.0;
pub const MIN_PRIMARY_WIDTH: f32 = 180.0;
pub const MAX_PRIMARY_RATIO: f32 = 0.45;

pub const DEFAULT_SECONDARY_WIDTH: f32 = 340.0;
pub const MIN_SECONDARY_WIDTH: f32 = 260.0;
pub const MAX_SECONDARY_RATIO: f32 = 0.50;

pub const DEFAULT_BOTTOM_HEIGHT: f32 = 220.0;
pub const MIN_BOTTOM_HEIGHT: f32 = 120.0;
pub const MAX_BOTTOM_RATIO: f32 = 0.60;

pub const MIN_EDITOR_WIDTH: f32 = 280.0;
pub const MIN_EDITOR_HEIGHT: f32 = 160.0;
pub const RESPONSIVE_COLLAPSE_WIDTH: f32 = 960.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SidebarView {
    Explorer,
    Search,
    Git,
    Debug,
    Extensions,
    Settings,
}

impl SidebarView {
    pub const PRIMARY: [Self; 5] = [
        Self::Explorer,
        Self::Search,
        Self::Git,
        Self::Debug,
        Self::Extensions,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Explorer => "EXPLORADOR",
            Self::Search => "BÚSQUEDA",
            Self::Git => "CONTROL DE CÓDIGO FUENTE",
            Self::Debug => "DEPURACIÓN",
            Self::Extensions => "EXTENSIONES WASM",
            Self::Settings => "CONFIGURACIÓN",
        }
    }

    pub fn icon_path(self) -> &'static str {
        match self {
            Self::Explorer => "icons/explorer.svg",
            Self::Search => "icons/search.svg",
            Self::Git => "icons/git-branch.svg",
            Self::Debug => "icons/debug.svg",
            Self::Extensions => "icons/extensions.svg",
            Self::Settings => "icons/settings.svg",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BottomTab {
    Problems,
    Output,
    Terminal,
    DebugConsole,
}

impl BottomTab {
    pub const ALL: [Self; 4] = [
        Self::Problems,
        Self::Output,
        Self::Terminal,
        Self::DebugConsole,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Problems => "Problemas",
            Self::Output => "Salida",
            Self::Terminal => "Terminal",
            Self::DebugConsole => "Consola de depuración",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FocusZone {
    ActivityRail,
    PrimarySidebar,
    EditorArea,
    BottomPanel,
    SecondarySidebar,
    StatusBar,
}

impl FocusZone {
    pub const RING_ORDER: [Self; 6] = [
        Self::ActivityRail,
        Self::PrimarySidebar,
        Self::EditorArea,
        Self::BottomPanel,
        Self::SecondarySidebar,
        Self::StatusBar,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::ActivityRail => "Barra de actividad",
            Self::PrimarySidebar => "Panel lateral izquierdo",
            Self::EditorArea => "Área central",
            Self::BottomPanel => "Panel inferior",
            Self::SecondarySidebar => "Panel derecho (IA)",
            Self::StatusBar => "Barra de estado",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SplitterTarget {
    PrimarySidebar,
    SecondarySidebar,
    BottomPanel,
}

#[derive(Clone, Debug)]
pub struct ShellState {
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub primary_width: f32,
    pub secondary_width: f32,
    pub bottom_height: f32,
    pub user_primary_open: bool,
    pub user_secondary_open: bool,
    pub bottom_open: bool,
    pub bottom_maximized: bool,
    pub responsive_collapsed_primary: bool,
    pub responsive_collapsed_secondary: bool,
    pub active_sidebar: SidebarView,
    pub active_bottom_tab: BottomTab,
    pub focus_zone: FocusZone,
    pub theme_id: ThemeId,
}

impl Default for ShellState {
    fn default() -> Self {
        Self {
            viewport_width: 1280.0,
            viewport_height: 800.0,
            primary_width: DEFAULT_PRIMARY_WIDTH,
            secondary_width: DEFAULT_SECONDARY_WIDTH,
            bottom_height: DEFAULT_BOTTOM_HEIGHT,
            user_primary_open: true,
            user_secondary_open: true,
            bottom_open: true,
            bottom_maximized: false,
            responsive_collapsed_primary: false,
            responsive_collapsed_secondary: false,
            active_sidebar: SidebarView::Explorer,
            active_bottom_tab: BottomTab::Terminal,
            focus_zone: FocusZone::EditorArea,
            theme_id: ThemeId::Obsidian,
        }
    }
}

impl ShellState {
    pub fn effective_primary_open(&self) -> bool {
        self.user_primary_open && !self.responsive_collapsed_primary
    }

    pub fn effective_secondary_open(&self) -> bool {
        self.user_secondary_open && !self.responsive_collapsed_secondary
    }

    pub fn effective_bottom_open(&self) -> bool {
        self.bottom_open
    }

    pub fn clamped_primary_width(&self) -> f32 {
        let secondary = if self.effective_secondary_open() {
            self.secondary_width + SPLITTER_HIT_PX
        } else {
            0.0
        };
        let available = (self.viewport_width
            - ACTIVITY_RAIL_WIDTH
            - MIN_EDITOR_WIDTH
            - SPLITTER_HIT_PX
            - secondary)
            .max(MIN_PRIMARY_WIDTH);
        let max_allowed = (self.viewport_width * MAX_PRIMARY_RATIO)
            .min(available)
            .max(MIN_PRIMARY_WIDTH);
        self.primary_width.clamp(MIN_PRIMARY_WIDTH, max_allowed)
    }

    pub fn clamped_secondary_width(&self) -> f32 {
        let primary = if self.effective_primary_open() {
            self.primary_width + SPLITTER_HIT_PX
        } else {
            0.0
        };
        let available = (self.viewport_width
            - ACTIVITY_RAIL_WIDTH
            - MIN_EDITOR_WIDTH
            - SPLITTER_HIT_PX
            - primary)
            .max(MIN_SECONDARY_WIDTH);
        let max_allowed = (self.viewport_width * MAX_SECONDARY_RATIO)
            .min(available)
            .max(MIN_SECONDARY_WIDTH);
        self.secondary_width.clamp(MIN_SECONDARY_WIDTH, max_allowed)
    }

    pub fn clamped_bottom_height(&self) -> f32 {
        let body_height =
            (self.viewport_height - TITLE_BAR_HEIGHT - STATUS_BAR_HEIGHT).max(MIN_BOTTOM_HEIGHT);
        if self.bottom_maximized {
            return (body_height - SPLITTER_HIT_PX).max(MIN_BOTTOM_HEIGHT);
        }
        let available = (body_height - MIN_EDITOR_HEIGHT - SPLITTER_HIT_PX).max(MIN_BOTTOM_HEIGHT);
        let max_allowed = (self.viewport_height * MAX_BOTTOM_RATIO)
            .min(available)
            .max(MIN_BOTTOM_HEIGHT);
        self.bottom_height.clamp(MIN_BOTTOM_HEIGHT, max_allowed)
    }

    pub fn resize_splitter(&mut self, target: SplitterTarget, requested_size: f32) {
        match target {
            SplitterTarget::PrimarySidebar => {
                self.primary_width = requested_size;
                self.primary_width = self.clamped_primary_width();
            }
            SplitterTarget::SecondarySidebar => {
                self.secondary_width = requested_size;
                self.secondary_width = self.clamped_secondary_width();
            }
            SplitterTarget::BottomPanel => {
                self.bottom_maximized = false;
                self.bottom_height = requested_size;
                self.bottom_height = self.clamped_bottom_height();
            }
        }
    }

    pub fn reset_splitter(&mut self, target: SplitterTarget) {
        match target {
            SplitterTarget::PrimarySidebar => {
                self.primary_width = DEFAULT_PRIMARY_WIDTH;
                self.primary_width = self.clamped_primary_width();
            }
            SplitterTarget::SecondarySidebar => {
                self.secondary_width = DEFAULT_SECONDARY_WIDTH;
                self.secondary_width = self.clamped_secondary_width();
            }
            SplitterTarget::BottomPanel => {
                self.bottom_maximized = false;
                self.bottom_height = DEFAULT_BOTTOM_HEIGHT;
                self.bottom_height = self.clamped_bottom_height();
            }
        }
    }

    pub fn apply_viewport(&mut self, width: f32, height: f32) {
        self.viewport_width = width.max(360.0);
        self.viewport_height = height.max(260.0);

        if self.viewport_width < RESPONSIVE_COLLAPSE_WIDTH {
            if self.user_secondary_open {
                self.responsive_collapsed_secondary = true;
            }
            let min_needed_with_primary =
                ACTIVITY_RAIL_WIDTH + MIN_PRIMARY_WIDTH + SPLITTER_HIT_PX + MIN_EDITOR_WIDTH;
            if self.viewport_width < min_needed_with_primary || self.viewport_width < 760.0 {
                if self.user_primary_open {
                    self.responsive_collapsed_primary = true;
                }
            } else {
                self.responsive_collapsed_primary = false;
            }
        } else {
            self.responsive_collapsed_secondary = false;
            self.responsive_collapsed_primary = false;
        }

        self.primary_width = self.clamped_primary_width();
        self.secondary_width = self.clamped_secondary_width();
        self.bottom_height = self.clamped_bottom_height();
        self.ensure_focus_visible();
    }

    pub fn select_activity(&mut self, view: SidebarView) {
        if self.active_sidebar == view && self.effective_primary_open() {
            self.user_primary_open = false;
            self.responsive_collapsed_primary = false;
            self.ensure_focus_visible();
        } else {
            self.active_sidebar = view;
            self.user_primary_open = true;
            self.responsive_collapsed_primary = false;
            self.focus_zone = FocusZone::PrimarySidebar;
        }
    }

    pub fn toggle_primary_sidebar(&mut self) {
        let next = !self.effective_primary_open();
        self.user_primary_open = next;
        self.responsive_collapsed_primary = false;
        if next {
            self.focus_zone = FocusZone::PrimarySidebar;
        } else {
            self.ensure_focus_visible();
        }
    }

    pub fn toggle_secondary_sidebar(&mut self) {
        let next = !self.effective_secondary_open();
        self.user_secondary_open = next;
        self.responsive_collapsed_secondary = false;
        if next {
            self.focus_zone = FocusZone::SecondarySidebar;
        } else {
            self.ensure_focus_visible();
        }
    }

    pub fn toggle_bottom_panel(&mut self) {
        self.bottom_open = !self.bottom_open;
        if self.bottom_open {
            self.focus_zone = FocusZone::BottomPanel;
        } else {
            self.bottom_maximized = false;
            self.ensure_focus_visible();
        }
    }

    pub fn toggle_bottom_maximized(&mut self) {
        if !self.bottom_open {
            self.bottom_open = true;
            self.bottom_maximized = true;
        } else {
            self.bottom_maximized = !self.bottom_maximized;
        }
        self.focus_zone = FocusZone::BottomPanel;
    }

    pub fn select_bottom_tab(&mut self, tab: BottomTab) {
        self.active_bottom_tab = tab;
        self.bottom_open = true;
        self.focus_zone = FocusZone::BottomPanel;
    }

    pub fn visible_focus_zones(&self) -> Vec<FocusZone> {
        FocusZone::RING_ORDER
            .into_iter()
            .filter(|zone| match zone {
                FocusZone::ActivityRail => true,
                FocusZone::PrimarySidebar => self.effective_primary_open(),
                FocusZone::EditorArea => !self.bottom_maximized,
                FocusZone::BottomPanel => self.effective_bottom_open(),
                FocusZone::SecondarySidebar => self.effective_secondary_open(),
                FocusZone::StatusBar => true,
            })
            .collect()
    }

    pub fn cycle_focus(&mut self, forward: bool) -> FocusZone {
        let zones = self.visible_focus_zones();
        let current_idx = zones
            .iter()
            .position(|z| *z == self.focus_zone)
            .unwrap_or(0);
        let next_idx = if forward {
            (current_idx + 1) % zones.len()
        } else {
            (current_idx + zones.len() - 1) % zones.len()
        };
        self.focus_zone = zones[next_idx];
        self.focus_zone
    }

    pub fn ensure_focus_visible(&mut self) {
        let zones = self.visible_focus_zones();
        if !zones.contains(&self.focus_zone) {
            self.focus_zone = FocusZone::EditorArea;
            if !zones.contains(&self.focus_zone) {
                self.focus_zone = zones[0];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_ring_cycles_forward_and_backward_skipping_collapsed_zones() {
        let mut shell = ShellState::default();
        assert_eq!(shell.focus_zone, FocusZone::EditorArea);

        assert_eq!(shell.cycle_focus(true), FocusZone::BottomPanel);
        assert_eq!(shell.cycle_focus(true), FocusZone::SecondarySidebar);
        assert_eq!(shell.cycle_focus(true), FocusZone::StatusBar);
        assert_eq!(shell.cycle_focus(true), FocusZone::ActivityRail);
        assert_eq!(shell.cycle_focus(true), FocusZone::PrimarySidebar);
        assert_eq!(shell.cycle_focus(true), FocusZone::EditorArea);

        shell.toggle_bottom_panel();
        shell.toggle_secondary_sidebar();
        assert_eq!(shell.focus_zone, FocusZone::EditorArea);
        assert_eq!(shell.cycle_focus(true), FocusZone::StatusBar);
        assert_eq!(shell.cycle_focus(false), FocusZone::EditorArea);
        assert_eq!(shell.cycle_focus(false), FocusZone::PrimarySidebar);
    }

    #[test]
    fn splitter_resize_clamps_and_double_click_resets() {
        let mut shell = ShellState::default();
        shell.apply_viewport(1280.0, 800.0);

        shell.resize_splitter(SplitterTarget::PrimarySidebar, 50.0);
        assert_eq!(shell.primary_width, MIN_PRIMARY_WIDTH);

        shell.resize_splitter(SplitterTarget::PrimarySidebar, 900.0);
        assert!(shell.primary_width <= 1280.0 * MAX_PRIMARY_RATIO + 0.01);

        shell.reset_splitter(SplitterTarget::PrimarySidebar);
        assert_eq!(shell.primary_width, DEFAULT_PRIMARY_WIDTH);

        shell.resize_splitter(SplitterTarget::BottomPanel, 40.0);
        assert_eq!(shell.bottom_height, MIN_BOTTOM_HEIGHT);
        shell.reset_splitter(SplitterTarget::BottomPanel);
        assert_eq!(shell.bottom_height, DEFAULT_BOTTOM_HEIGHT);
    }

    #[test]
    fn responsive_collapse_under_960_and_restore_above_960() {
        let mut shell = ShellState::default();
        assert!(shell.effective_primary_open());
        assert!(shell.effective_secondary_open());

        shell.apply_viewport(900.0, 700.0);
        assert!(!shell.effective_secondary_open());
        assert!(shell.effective_primary_open());

        shell.apply_viewport(680.0, 700.0);
        assert!(!shell.effective_secondary_open());
        assert!(!shell.effective_primary_open());

        shell.apply_viewport(1280.0, 800.0);
        assert!(shell.effective_secondary_open());
        assert!(shell.effective_primary_open());
    }

    #[test]
    fn clicking_active_activity_toggles_primary_sidebar() {
        let mut shell = ShellState::default();
        assert!(shell.effective_primary_open());
        shell.select_activity(SidebarView::Explorer);
        assert!(!shell.effective_primary_open());
        shell.select_activity(SidebarView::Git);
        assert!(shell.effective_primary_open());
        assert_eq!(shell.active_sidebar, SidebarView::Git);
        assert_eq!(shell.focus_zone, FocusZone::PrimarySidebar);
    }
}
