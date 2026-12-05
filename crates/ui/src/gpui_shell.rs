//! Native GPUI shell renderer for Nexo IDE (`A-010`).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use gpui::{
    AnyElement, App, Application, Bounds, Context, Div, Entity, FocusHandle, Focusable, KeyBinding,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, SharedString, Stateful, Window,
    WindowBounds, WindowOptions, actions, div, prelude::*, px, size, svg,
};

use crate::assets::NexoAssets;
use crate::gpui_editor::{EditorView, bind_editor_keys};
use crate::shell::{
    ACTIVITY_RAIL_WIDTH, BottomTab, FocusZone, MIN_EDITOR_WIDTH, SPLITTER_HIT_PX,
    STATUS_BAR_HEIGHT, ShellState, SidebarView, SplitterTarget, TITLE_BAR_HEIGHT,
};
use crate::theme::Theme;

fn initial_editor_text() -> String {
    let mut text = String::from(
        "// Nexo IDE — Editor nativo GPUI + Ropey (A-011)\n\
         // Sin Electron, Chromium ni WebView.\n\
         // Soporta UTF-8 completo (áéíóú ñ 🚀), IME, selección y virtualización.\n\n\
         pub fn bienvenida() -> &'static str {\n\
         \t\"Edición nativa fluida en Rust + GPUI\"\n\
         }\n\n\
         // Atajos principales del shell y del editor:\n\
         // - F6 / Shift+F6 : Recorrer zonas visibles del shell\n\
         // - Ctrl+B        : Mostrar / ocultar panel lateral izquierdo\n\
         // - Ctrl+J        : Mostrar / ocultar panel inferior\n\
         // - Ctrl+Alt+B    : Mostrar / ocultar panel derecho (IA)\n\
         // - Ctrl+Shift+T  : Alternar tema (Obsidian / Daylight / High Contrast)\n\
         // - Ctrl+Z / Ctrl+Y / Ctrl+Shift+Z : Deshacer / Rehacer\n\
         // - Ctrl+C / Ctrl+X / Ctrl+V / Ctrl+A : Portapapeles y selección\n\n",
    );
    for idx in 18..=72 {
        text.push_str(&format!(
            "let linea_{idx:02}: &str = \"Línea virtualizada #{idx:02} — Unicode OK (ñ, á, 🚀)\";\n"
        ));
    }
    text
}

actions!(
    nexo_shell,
    [
        TogglePrimarySidebar,
        ToggleBottomPanel,
        ToggleSecondarySidebar,
        FocusNextZone,
        FocusPrevZone,
        TabNext,
        TabPrev,
        CycleTheme,
        Quit,
    ]
);

static LOG_SINK: OnceLock<Mutex<Option<File>>> = OnceLock::new();

struct ShellLogger;

impl log::Log for ShellLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        if let Some(sink) = LOG_SINK.get()
            && let Ok(mut guard) = sink.lock()
            && let Some(file) = guard.as_mut()
        {
            let _ = writeln!(
                file,
                "[{}] {}: {}",
                record.level(),
                record.target(),
                record.args()
            );
            let _ = file.flush();
        }
    }

    fn flush(&self) {}
}

fn init_logger(log_path: Option<PathBuf>) {
    let file = log_path.and_then(|p| {
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(p)
            .ok()
    });
    let _ = LOG_SINK.set(Mutex::new(file));
    let _ = log::set_logger(&ShellLogger);
    log::set_max_level(log::LevelFilter::Info);
}

#[derive(Clone, Copy, Debug)]
struct DragSplitter {
    target: SplitterTarget,
    start_coord: f32,
    start_size: f32,
}

#[derive(Clone, Debug)]
pub struct ShellOptions {
    pub auto_verify_secs: Option<u64>,
    pub log_file: Option<PathBuf>,
}

impl ShellOptions {
    pub fn from_args(args: &[String]) -> Self {
        let mut auto_verify_secs = None;
        let mut log_file = None;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--auto-verify" if i + 1 < args.len() => {
                    auto_verify_secs = args[i + 1].parse::<u64>().ok();
                    i += 2;
                }
                "--log-file" if i + 1 < args.len() => {
                    log_file = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                }
                _ => i += 1,
            }
        }
        Self {
            auto_verify_secs,
            log_file,
        }
    }
}

struct ZoneFocusHandles {
    root: FocusHandle,
    activity: FocusHandle,
    primary: FocusHandle,
    editor: FocusHandle,
    bottom: FocusHandle,
    secondary: FocusHandle,
    status: FocusHandle,
}

impl ZoneFocusHandles {
    fn new(cx: &mut Context<NexoShellView>) -> Self {
        Self {
            root: cx.focus_handle(),
            activity: cx.focus_handle().tab_index(1).tab_stop(true),
            primary: cx.focus_handle().tab_index(2).tab_stop(true),
            editor: cx.focus_handle().tab_index(3).tab_stop(true),
            bottom: cx.focus_handle().tab_index(4).tab_stop(true),
            secondary: cx.focus_handle().tab_index(5).tab_stop(true),
            status: cx.focus_handle().tab_index(6).tab_stop(true),
        }
    }

    fn handle_for(&self, zone: FocusZone) -> &FocusHandle {
        match zone {
            FocusZone::ActivityRail => &self.activity,
            FocusZone::PrimarySidebar => &self.primary,
            FocusZone::EditorArea => &self.editor,
            FocusZone::BottomPanel => &self.bottom,
            FocusZone::SecondarySidebar => &self.secondary,
            FocusZone::StatusBar => &self.status,
        }
    }
}

pub struct NexoShellView {
    state: ShellState,
    theme: Theme,
    handles: ZoneFocusHandles,
    editor: Entity<EditorView>,
    dragging: Option<DragSplitter>,
    resize_events: usize,
}

impl NexoShellView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut state = ShellState::default();
        let vp = window.viewport_size();
        state.apply_viewport(f32::from(vp.width), f32::from(vp.height));
        let theme = Theme::builtin(state.theme_id);
        let handles = ZoneFocusHandles::new(cx);
        let editor_focus = handles.editor.clone();
        let editor_theme = theme.clone();
        let sample = initial_editor_text();
        let editor = cx.new(|_| EditorView::new(&sample, editor_theme, editor_focus));
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        window.focus(&handles.editor);
        Self {
            state,
            theme,
            handles,
            editor,
            dragging: None,
            resize_events: 0,
        }
    }

    fn focus_active_zone(&self, window: &mut Window) {
        window.focus(self.handles.handle_for(self.state.focus_zone));
    }

    fn on_toggle_primary(
        &mut self,
        _: &TogglePrimarySidebar,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.toggle_primary_sidebar();
        self.focus_active_zone(w);
        log::info!(
            target: "nexo_shell",
            "toggle_primary open={} focus={:?}",
            self.state.effective_primary_open(),
            self.state.focus_zone
        );
        cx.notify();
    }

    fn on_toggle_bottom(&mut self, _: &ToggleBottomPanel, w: &mut Window, cx: &mut Context<Self>) {
        self.state.toggle_bottom_panel();
        self.focus_active_zone(w);
        log::info!(
            target: "nexo_shell",
            "toggle_bottom open={} focus={:?}",
            self.state.effective_bottom_open(),
            self.state.focus_zone
        );
        cx.notify();
    }

    fn on_toggle_secondary(
        &mut self,
        _: &ToggleSecondarySidebar,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.toggle_secondary_sidebar();
        self.focus_active_zone(w);
        log::info!(
            target: "nexo_shell",
            "toggle_secondary open={} focus={:?}",
            self.state.effective_secondary_open(),
            self.state.focus_zone
        );
        cx.notify();
    }

    fn on_focus_next_zone(&mut self, _: &FocusNextZone, w: &mut Window, cx: &mut Context<Self>) {
        let next = self.state.cycle_focus(true);
        self.focus_active_zone(w);
        log::info!(target: "nexo_shell", "focus_next zone={:?}", next);
        cx.notify();
    }

    fn on_focus_prev_zone(&mut self, _: &FocusPrevZone, w: &mut Window, cx: &mut Context<Self>) {
        let prev = self.state.cycle_focus(false);
        self.focus_active_zone(w);
        log::info!(target: "nexo_shell", "focus_prev zone={:?}", prev);
        cx.notify();
    }

    fn on_tab_next(&mut self, _: &TabNext, w: &mut Window, cx: &mut Context<Self>) {
        w.focus_next();
        cx.notify();
    }

    fn on_tab_prev(&mut self, _: &TabPrev, w: &mut Window, cx: &mut Context<Self>) {
        w.focus_prev();
        cx.notify();
    }

    fn on_cycle_theme(&mut self, _: &CycleTheme, _: &mut Window, cx: &mut Context<Self>) {
        self.cycle_theme(cx);
    }

    fn cycle_theme(&mut self, cx: &mut Context<Self>) {
        self.state.theme_id = self.state.theme_id.next();
        self.theme = Theme::builtin(self.state.theme_id);
        let next_theme = self.theme.clone();
        self.editor
            .update(cx, |ed, cx| ed.set_theme(next_theme, cx));
        log::info!(target: "nexo_shell", "theme_changed id={}", self.theme.id);
        cx.notify();
    }

    fn on_splitter_down(
        &mut self,
        target: SplitterTarget,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        if ev.click_count >= 2 {
            self.state.reset_splitter(target);
            self.dragging = None;
            log::info!(target: "nexo_shell", "splitter_reset target={:?}", target);
            cx.notify();
            return;
        }
        let (coord, start_size) = match target {
            SplitterTarget::PrimarySidebar => (f32::from(ev.position.x), self.state.primary_width),
            SplitterTarget::SecondarySidebar => {
                (f32::from(ev.position.x), self.state.secondary_width)
            }
            SplitterTarget::BottomPanel => (f32::from(ev.position.y), self.state.bottom_height),
        };
        self.dragging = Some(DragSplitter {
            target,
            start_coord: coord,
            start_size,
        });
        cx.notify();
    }

    fn on_root_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.dragging else {
            return;
        };
        let next = match drag.target {
            SplitterTarget::PrimarySidebar => {
                drag.start_size + (f32::from(ev.position.x) - drag.start_coord)
            }
            SplitterTarget::SecondarySidebar => {
                drag.start_size - (f32::from(ev.position.x) - drag.start_coord)
            }
            SplitterTarget::BottomPanel => {
                drag.start_size - (f32::from(ev.position.y) - drag.start_coord)
            }
        };
        self.state.resize_splitter(drag.target, next);
        cx.notify();
    }

    fn on_root_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(drag) = self.dragging.take() {
            log::info!(
                target: "nexo_shell",
                "splitter_drag_end target={:?} primary={:.0} secondary={:.0} bottom={:.0}",
                drag.target,
                self.state.primary_width,
                self.state.secondary_width,
                self.state.bottom_height
            );
            cx.notify();
        }
    }

    fn zone_frame(&self, zone: FocusZone, base: Stateful<Div>) -> Stateful<Div> {
        let t = &self.theme.tokens;
        let is_active = self.state.focus_zone == zone;
        if is_active {
            base.border_2().border_color(t.border_focus.to_gpui())
        } else {
            base.border_1().border_color(t.border_subtle.to_gpui())
        }
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme.tokens;
        let primary_open = self.state.effective_primary_open();
        let bottom_open = self.state.effective_bottom_open();
        let secondary_open = self.state.effective_secondary_open();

        div()
            .id("title-bar")
            .h(px(TITLE_BAR_HEIGHT))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px(px(12.))
            .bg(t.bg_surface.to_gpui())
            .border_b_1()
            .border_color(t.border_subtle.to_gpui())
            .text_size(px(12.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        svg()
                            .path("icons/nexo-mark.svg")
                            .size(px(18.))
                            .text_color(t.accent_primary.to_gpui()),
                    )
                    .child(div().text_color(t.fg_primary.to_gpui()).child("Nexo IDE"))
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(t.bg_subtle.to_gpui())
                            .border_1()
                            .border_color(t.border_subtle.to_gpui())
                            .text_size(px(11.))
                            .text_color(t.fg_secondary.to_gpui())
                            .child("Local"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(self.icon_toggle_button(
                        "toggle-left",
                        "icons/panel-left.svg",
                        primary_open,
                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                            this.state.toggle_primary_sidebar();
                            this.focus_active_zone(w);
                            cx.notify();
                        }),
                    ))
                    .child(self.icon_toggle_button(
                        "toggle-bottom",
                        "icons/panel-bottom.svg",
                        bottom_open,
                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                            this.state.toggle_bottom_panel();
                            this.focus_active_zone(w);
                            cx.notify();
                        }),
                    ))
                    .child(self.icon_toggle_button(
                        "toggle-right",
                        "icons/panel-right.svg",
                        secondary_open,
                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                            this.state.toggle_secondary_sidebar();
                            this.focus_active_zone(w);
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .id("theme-cycle-btn")
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(4.))
                            .bg(t.bg_subtle.to_gpui())
                            .border_1()
                            .border_color(t.border_subtle.to_gpui())
                            .text_size(px(11.))
                            .text_color(t.fg_secondary.to_gpui())
                            .cursor_pointer()
                            .hover(|s| s.bg(t.bg_hover.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                    this.cycle_theme(cx);
                                }),
                            )
                            .child(SharedString::from(self.theme.name.clone())),
                    ),
            )
    }

    fn icon_toggle_button(
        &self,
        id: &'static str,
        icon_path: &'static str,
        active: bool,
        on_click: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let t = &self.theme.tokens;
        div()
            .id(id)
            .w(px(26.))
            .h(px(24.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(if active {
                t.bg_selection.to_gpui()
            } else {
                t.bg_subtle.to_gpui()
            })
            .hover(|s| s.bg(t.bg_hover.to_gpui()))
            .on_mouse_up(MouseButton::Left, on_click)
            .child(svg().path(icon_path).size(px(15.)).text_color(if active {
                t.accent_primary.to_gpui()
            } else {
                t.fg_secondary.to_gpui()
            }))
    }

    fn render_activity_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme.tokens;
        let zone_focused = self.state.focus_zone == FocusZone::ActivityRail;
        let primary_open = self.state.effective_primary_open();

        let make_item = |view: SidebarView, idx: usize| {
            let selected = primary_open && self.state.active_sidebar == view;
            div()
                .id(("activity-item", idx))
                .w(px(36.))
                .h(px(36.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(if selected {
                    t.bg_selection.to_gpui()
                } else {
                    t.bg_surface.to_gpui()
                })
                .border_l_2()
                .border_color(if selected {
                    t.accent_primary.to_gpui()
                } else {
                    t.bg_surface.to_gpui()
                })
                .hover(|s| s.bg(t.bg_hover.to_gpui()))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                        this.state.select_activity(view);
                        this.focus_active_zone(w);
                        cx.notify();
                    }),
                )
                .child(
                    svg()
                        .path(view.icon_path())
                        .size(px(20.))
                        .text_color(if selected {
                            t.fg_primary.to_gpui()
                        } else {
                            t.fg_secondary.to_gpui()
                        }),
                )
        };

        div()
            .id("activity-rail")
            .track_focus(&self.handles.activity)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, w, cx| {
                    this.state.focus_zone = FocusZone::ActivityRail;
                    this.focus_active_zone(w);
                    cx.notify();
                }),
            )
            .w(px(ACTIVITY_RAIL_WIDTH))
            .h_full()
            .flex()
            .flex_col()
            .justify_between()
            .items_center()
            .py(px(6.))
            .bg(t.bg_surface.to_gpui())
            .border_r_1()
            .border_color(if zone_focused {
                t.border_focus.to_gpui()
            } else {
                t.border_subtle.to_gpui()
            })
            .child(
                div().flex().flex_col().items_center().gap(px(4.)).children(
                    SidebarView::PRIMARY
                        .into_iter()
                        .enumerate()
                        .map(|(ix, view)| make_item(view, ix)),
                ),
            )
            .child(make_item(SidebarView::Settings, 99))
    }

    fn render_primary_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let width = self.state.clamped_primary_width();
        let view = self.state.active_sidebar;
        let hint = match view {
            SidebarView::Explorer => {
                "Sin carpeta abierta. El árbol de archivos se conectará en A-012."
            }
            SidebarView::Search => "Búsqueda global disponible tras C-021 / A-021.",
            SidebarView::Git => "Control de código fuente disponible tras C-031 / A-031.",
            SidebarView::Debug => "Sesiones DAP disponibles tras C-051 / A-051.",
            SidebarView::Extensions => "Extensiones WASM locales disponibles tras C-052 / A-052.",
            SidebarView::Settings => "Usa Ctrl+Shift+T o la barra superior para cambiar de tema.",
        };

        self.zone_frame(
            FocusZone::PrimarySidebar,
            div()
                .id("primary-sidebar")
                .track_focus(&self.handles.primary)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, w, cx| {
                        this.state.focus_zone = FocusZone::PrimarySidebar;
                        this.focus_active_zone(w);
                        cx.notify();
                    }),
                )
                .w(px(width))
                .h_full()
                .flex()
                .flex_col()
                .bg(t.bg_surface.to_gpui()),
        )
        .child(
            div()
                .h(px(32.))
                .px(px(12.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .bg(t.bg_subtle.to_gpui())
                .border_b_1()
                .border_color(t.border_subtle.to_gpui())
                .text_size(px(11.))
                .text_color(t.fg_secondary.to_gpui())
                .child(view.title()),
        )
        .child(
            div()
                .flex_1()
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .text_size(px(12.))
                .text_color(t.fg_secondary.to_gpui())
                .child(hint)
                .child(
                    div()
                        .p(px(8.))
                        .rounded(px(4.))
                        .bg(t.bg_canvas.to_gpui())
                        .border_1()
                        .border_color(t.border_subtle.to_gpui())
                        .text_size(px(11.))
                        .text_color(t.fg_muted.to_gpui())
                        .child(format!(
                            "Ancho actual: {:.0} px (doble clic en divisor para 260 px)",
                            width
                        )),
                ),
        )
        .into_any_element()
    }

    fn render_editor_area(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let ed = self.editor.read(cx);
        let dirty = ed.model.is_dirty();
        let rev = ed.model.revision().0;
        let line_count = ed.model.line_count();

        self.zone_frame(
            FocusZone::EditorArea,
            div()
                .id("editor-area")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, w, cx| {
                        this.state.focus_zone = FocusZone::EditorArea;
                        this.focus_active_zone(w);
                        cx.notify();
                    }),
                )
                .flex_1()
                .min_w(px(MIN_EDITOR_WIDTH))
                .h_full()
                .flex()
                .flex_col()
                .bg(t.bg_canvas.to_gpui()),
        )
        .child(
            div()
                .h(px(34.))
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .bg(t.bg_subtle.to_gpui())
                .border_b_1()
                .border_color(t.border_subtle.to_gpui())
                .child(
                    div()
                        .h_full()
                        .px(px(14.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .bg(t.bg_surface.to_gpui())
                        .border_t_2()
                        .border_r_1()
                        .border_color(t.accent_primary.to_gpui())
                        .text_size(px(12.))
                        .text_color(t.fg_primary.to_gpui())
                        .child("welcome.rs")
                        .when(dirty, |tab| {
                            tab.child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(t.status_warning.to_gpui())
                                    .child("●"),
                            )
                        }),
                ),
        )
        .child(
            div()
                .h(px(24.))
                .px(px(12.))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(t.border_subtle.to_gpui())
                .text_size(px(11.))
                .text_color(t.fg_muted.to_gpui())
                .child(format!(
                    "src › welcome.rs · Ropey rev {rev} · {line_count} líneas"
                )),
        )
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .child(self.editor.clone()),
        )
        .into_any_element()
    }

    fn render_bottom_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let height = self.state.clamped_bottom_height();
        let active_tab = self.state.active_bottom_tab;

        let body = match active_tab {
            BottomTab::Problems => "0 errores, 0 advertencias.",
            BottomTab::Output => "Salida de servicios del workspace (A-010 listo).",
            BottomTab::Terminal => "Terminal PTY integrada pendiente de C-030 / A-030.",
            BottomTab::DebugConsole => "Consola de depuración DAP pendiente de C-051 / A-051.",
        };

        self.zone_frame(
            FocusZone::BottomPanel,
            div()
                .id("bottom-panel")
                .track_focus(&self.handles.bottom)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, w, cx| {
                        this.state.focus_zone = FocusZone::BottomPanel;
                        this.focus_active_zone(w);
                        cx.notify();
                    }),
                )
                .h(px(height))
                .w_full()
                .flex()
                .flex_col()
                .bg(t.bg_surface.to_gpui()),
        )
        .child(
            div()
                .h(px(32.))
                .px(px(10.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .bg(t.bg_subtle.to_gpui())
                .border_b_1()
                .border_color(t.border_subtle.to_gpui())
                .child(div().flex().flex_row().items_center().gap(px(4.)).children(
                    BottomTab::ALL.into_iter().enumerate().map(|(ix, tab)| {
                        let selected = tab == active_tab;
                        div()
                            .id(("bottom-tab", ix))
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .bg(if selected {
                                t.bg_surface.to_gpui()
                            } else {
                                t.bg_subtle.to_gpui()
                            })
                            .text_color(if selected {
                                t.fg_primary.to_gpui()
                            } else {
                                t.fg_secondary.to_gpui()
                            })
                            .hover(|s| s.bg(t.bg_hover.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                                    this.state.select_bottom_tab(tab);
                                    this.focus_active_zone(w);
                                    cx.notify();
                                }),
                            )
                            .child(tab.label())
                    }),
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .child(self.icon_toggle_button(
                            "bottom-maximize",
                            "icons/chevron-up.svg",
                            self.state.bottom_maximized,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                this.state.toggle_bottom_maximized();
                                this.focus_active_zone(w);
                                cx.notify();
                            }),
                        ))
                        .child(self.icon_toggle_button(
                            "bottom-close",
                            "icons/close.svg",
                            false,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                this.state.toggle_bottom_panel();
                                this.focus_active_zone(w);
                                cx.notify();
                            }),
                        )),
                ),
        )
        .child(
            div()
                .flex_1()
                .p(px(12.))
                .text_size(px(12.))
                .text_color(t.fg_secondary.to_gpui())
                .child(body),
        )
        .into_any_element()
    }

    fn render_secondary_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let width = self.state.clamped_secondary_width();

        self.zone_frame(
            FocusZone::SecondarySidebar,
            div()
                .id("secondary-sidebar")
                .track_focus(&self.handles.secondary)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, w, cx| {
                        this.state.focus_zone = FocusZone::SecondarySidebar;
                        this.focus_active_zone(w);
                        cx.notify();
                    }),
                )
                .w(px(width))
                .h_full()
                .flex()
                .flex_col()
                .bg(t.bg_surface.to_gpui()),
        )
        .child(
            div()
                .h(px(32.))
                .px(px(12.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .bg(t.bg_subtle.to_gpui())
                .border_b_1()
                .border_color(t.border_subtle.to_gpui())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            svg()
                                .path("icons/ai-spark.svg")
                                .size(px(15.))
                                .text_color(t.accent_primary.to_gpui()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.fg_secondary.to_gpui())
                                .child("ASISTENTE IA"),
                        ),
                )
                .child(
                    div()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .bg(t.bg_canvas.to_gpui())
                        .text_size(px(11.))
                        .text_color(t.fg_muted.to_gpui())
                        .child("Listo (A-040)"),
                ),
        )
        .child(
            div()
                .flex_1()
                .p(px(12.))
                .flex()
                .flex_col()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .text_color(t.fg_secondary.to_gpui())
                        .child("Contexto explícito: sin archivos adjuntos.")
                        .child(
                            div()
                                .p(px(10.))
                                .rounded(px(6.))
                                .bg(t.bg_canvas.to_gpui())
                                .border_1()
                                .border_color(t.border_subtle.to_gpui())
                                .text_size(px(12.))
                                .text_color(t.fg_muted.to_gpui())
                                .child("Panel derecho preparado para conversación, diff por archivo y aprobaciones explícitas en Fase 4."),
                        ),
                )
                .child(
                    div()
                        .p(px(8.))
                        .rounded(px(6.))
                        .bg(t.bg_canvas.to_gpui())
                        .border_1()
                        .border_color(t.border_strong.to_gpui())
                        .text_size(px(12.))
                        .text_color(t.fg_muted.to_gpui())
                        .child("Prompt IA (disponible tras C-040 / A-040)"),
                ),
        )
        .into_any_element()
    }

    fn render_status_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme.tokens;
        let scale = window.scale_factor();
        let zone_focused = self.state.focus_zone == FocusZone::StatusBar;
        let ed = self.editor.read(cx);
        let (ln, col) = ed.model.cursor_display_coords();
        let eol = ed.model.line_ending().label();
        let dirty_label = if ed.model.is_dirty() {
            "Modificado"
        } else {
            "Guardado"
        };

        div()
            .id("status-bar")
            .track_focus(&self.handles.status)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, w, cx| {
                    this.state.focus_zone = FocusZone::StatusBar;
                    this.focus_active_zone(w);
                    cx.notify();
                }),
            )
            .h(px(STATUS_BAR_HEIGHT))
            .w_full()
            .px(px(10.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .bg(t.bg_subtle.to_gpui())
            .border_t_1()
            .border_color(if zone_focused {
                t.border_focus.to_gpui()
            } else {
                t.border_subtle.to_gpui()
            })
            .text_size(px(11.))
            .text_color(t.fg_secondary.to_gpui())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(3.))
                            .bg(t.accent_primary.to_gpui())
                            .text_color(t.fg_inverse.to_gpui())
                            .child("Local"),
                    )
                    .child("0 errores · 0 adv.")
                    .child(format!("Foco: {}", self.state.focus_zone.label())),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(format!("Ln {ln}, Col {col}"))
                    .child(eol)
                    .child("UTF-8")
                    .child(dirty_label)
                    .child(format!("DPI {:.0}%", scale * 100.0))
                    .child(SharedString::from(self.theme.name.clone())),
            )
    }

    fn render_splitter(&self, target: SplitterTarget, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let is_dragging = self.dragging.is_some_and(|d| d.target == target);
        let color = if is_dragging {
            t.accent_primary.to_gpui()
        } else {
            t.border_subtle.to_gpui()
        };

        match target {
            SplitterTarget::PrimarySidebar | SplitterTarget::SecondarySidebar => div()
                .id(match target {
                    SplitterTarget::PrimarySidebar => "splitter-primary",
                    _ => "splitter-secondary",
                })
                .w(px(SPLITTER_HIT_PX))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_col_resize()
                .bg(t.bg_canvas.to_gpui())
                .hover(|s| s.bg(t.accent_primary.to_gpui()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        this.on_splitter_down(target, ev, cx);
                    }),
                )
                .child(div().w(px(1.)).h_full().bg(color))
                .into_any_element(),
            SplitterTarget::BottomPanel => div()
                .id("splitter-bottom")
                .h(px(SPLITTER_HIT_PX))
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_row_resize()
                .bg(t.bg_canvas.to_gpui())
                .hover(|s| s.bg(t.accent_primary.to_gpui()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        this.on_splitter_down(target, ev, cx);
                    }),
                )
                .child(div().h(px(1.)).w_full().bg(color))
                .into_any_element(),
        }
    }
}

impl Focusable for NexoShellView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.handles.root.clone()
    }
}

impl Render for NexoShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme.tokens;

        let mut center_col = div()
            .flex_1()
            .h_full()
            .min_w(px(MIN_EDITOR_WIDTH))
            .flex()
            .flex_col();
        if !self.state.bottom_maximized {
            center_col = center_col.child(self.render_editor_area(cx));
        }
        if self.state.effective_bottom_open() {
            if !self.state.bottom_maximized {
                center_col =
                    center_col.child(self.render_splitter(SplitterTarget::BottomPanel, cx));
            }
            center_col = center_col.child(self.render_bottom_panel(cx));
        }

        let mut body_row = div()
            .flex_1()
            .w_full()
            .min_h(px(160.))
            .flex()
            .flex_row()
            .child(self.render_activity_rail(cx));

        if self.state.effective_primary_open() {
            body_row = body_row
                .child(self.render_primary_sidebar(cx))
                .child(self.render_splitter(SplitterTarget::PrimarySidebar, cx));
        }

        body_row = body_row.child(center_col);

        if self.state.effective_secondary_open() {
            body_row = body_row
                .child(self.render_splitter(SplitterTarget::SecondarySidebar, cx))
                .child(self.render_secondary_sidebar(cx));
        }

        div()
            .id("nexo-shell-root")
            .key_context("NexoShell")
            .track_focus(&self.handles.root)
            .on_action(cx.listener(Self::on_toggle_primary))
            .on_action(cx.listener(Self::on_toggle_bottom))
            .on_action(cx.listener(Self::on_toggle_secondary))
            .on_action(cx.listener(Self::on_focus_next_zone))
            .on_action(cx.listener(Self::on_focus_prev_zone))
            .on_action(cx.listener(Self::on_tab_next))
            .on_action(cx.listener(Self::on_tab_prev))
            .on_action(cx.listener(Self::on_cycle_theme))
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg_canvas.to_gpui())
            .text_color(t.fg_primary.to_gpui())
            .child(self.render_title_bar(cx))
            .child(body_row)
            .child(self.render_status_bar(window, cx))
    }
}

pub fn run_shell(options: ShellOptions) {
    init_logger(options.log_file.clone());
    log::info!(target: "nexo_shell", "starting nexo_shell");

    Application::new()
        .with_assets(NexoAssets)
        .run(move |cx: &mut App| {
            cx.bind_keys([
                KeyBinding::new("ctrl-b", TogglePrimarySidebar, None),
                KeyBinding::new("ctrl-j", ToggleBottomPanel, None),
                KeyBinding::new("ctrl-alt-b", ToggleSecondarySidebar, None),
                KeyBinding::new("f6", FocusNextZone, None),
                KeyBinding::new("shift-f6", FocusPrevZone, None),
                KeyBinding::new("tab", TabNext, None),
                KeyBinding::new("shift-tab", TabPrev, None),
                KeyBinding::new("ctrl-shift-t", CycleTheme, None),
                KeyBinding::new("ctrl-q", Quit, None),
            ]);
            bind_editor_keys(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());

            let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |window, cx| cx.new(|cx| NexoShellView::new(window, cx)),
                )
                .expect("open Nexo Shell window");

            let auto_secs = options.auto_verify_secs;
            let _ = window.update(cx, |root, window, cx| {
                let scale = window.scale_factor();
                let vp = window.viewport_size();
                log::info!(
                    target: "nexo_shell",
                    "shell_window_opened scale={:.2} viewport={}x{} theme={}",
                    scale,
                    f32::from(vp.width),
                    f32::from(vp.height),
                    root.theme.id
                );

                cx.observe_window_bounds(window, |view, window, cx| {
                    let vp = window.viewport_size();
                    let w = f32::from(vp.width);
                    let h = f32::from(vp.height);
                    view.resize_events += 1;
                    view.state.apply_viewport(w, h);
                    log::info!(
                        target: "nexo_shell",
                        "shell_bounds_changed count={} viewport={:.0}x{:.0} primary_open={} secondary_open={}",
                        view.resize_events,
                        w,
                        h,
                        view.state.effective_primary_open(),
                        view.state.effective_secondary_open()
                    );
                    cx.notify();
                })
                .detach();

                cx.activate(true);

                if auto_secs.is_some() {
                    let z1 = root.state.cycle_focus(true);
                    root.focus_active_zone(window);
                    root.cycle_theme(cx);
                    root.state.resize_splitter(SplitterTarget::PrimarySidebar, 300.0);
                    root.state.resize_splitter(SplitterTarget::BottomPanel, 250.0);
                    root.state.resize_splitter(SplitterTarget::SecondarySidebar, 360.0);
                    root.state.focus_zone = FocusZone::EditorArea;
                    root.focus_active_zone(window);
                    root.editor.update(cx, |ed, cx| {
                        let _ = ed.model.replace_text_utf16(None, "// 🚀 ñ áéíóú ");
                        let _ = ed.model.replace_and_mark_text_utf16(None, "nihongo", None);
                        let _ = ed.model.replace_text_utf16(None, "日本語");
                        ed.model.move_left(true);
                        let _ = ed.model.undo();
                        let _ = ed.model.redo();
                        ed.model.scroll_by_lines(5);
                        let vis = ed.model.visible_line_range(300.0, 20.0);
                        let (ln, col) = ed.model.cursor_display_coords();
                        log::info!(
                            target: "nexo_shell",
                            "auto_verify_editor rev={} dirty={} ln={} col={} visible={}..{} scroll_top={}",
                            ed.model.revision().0,
                            ed.model.is_dirty(),
                            ln,
                            col,
                            vis.start,
                            vis.end,
                            ed.model.scroll_top_line
                        );
                        cx.notify();
                    });
                    log::info!(
                        target: "nexo_shell",
                        "auto_verify_exercise focus={:?} theme={} primary={:.0} bottom={:.0} secondary={:.0}",
                        z1,
                        root.theme.id,
                        root.state.primary_width,
                        root.state.bottom_height,
                        root.state.secondary_width
                    );
                    window.resize(size(px(900.0), px(680.0)));
                }
            });

            if let Some(secs) = auto_secs {
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_secs(secs))
                        .await;
                    log::info!(target: "nexo_shell", "auto_verify_complete_quitting");
                    let _ = cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
}
