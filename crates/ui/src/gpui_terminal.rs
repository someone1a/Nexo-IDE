//! Native GPUI integrated terminal panel (`A-030`).
//!
//! Renders `TerminalManager` sessions with ANSI/256-color/RGB styling, Unicode
//! wide cells, mouse selection, clipboard copy/paste, smart `Ctrl+C`, bounded
//! scrollback, viewport-driven PTY resize, and PowerShell/CMD tabs.

use std::{path::PathBuf, sync::Arc, time::Duration};

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, Entity, FocusHandle, Focusable,
    FontStyle, FontWeight, GlobalElementId, Hsla, KeyDownEvent, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ScrollWheelEvent,
    ShapedLine, SharedString, StrikethroughStyle, Style, TextRun, UnderlineStyle, Window, div,
    fill, point, prelude::*, px, size, svg,
};
use nexo_contracts::terminal::{
    TerminalId, TerminalKey, TerminalModifiers, TerminalService, TerminalShell, TerminalSize,
    TerminalState,
};

use crate::{
    terminal::{
        CtrlCOutcome, DEFAULT_TERMINAL_CELL_WIDTH, DEFAULT_TERMINAL_FONT_SIZE,
        DEFAULT_TERMINAL_LINE_HEIGHT, TerminalCellPoint, TerminalManager, build_row_display,
        describe_terminal_state, resolve_cell_style,
    },
    theme::{Theme, ThemeId},
};

const TERMINAL_POLL_INTERVAL: Duration = Duration::from_millis(24);
const PANEL_PADDING_X: f32 = 10.0;
const PANEL_PADDING_Y: f32 = 6.0;

#[derive(Clone)]
struct TerminalRowLayout {
    row_id: u64,
    col_to_byte: Vec<usize>,
    shaped: ShapedLine,
}

#[derive(Clone)]
struct TerminalLayoutSnapshot {
    text_left: Pixels,
    text_top: Pixels,
    line_height: f32,
    rows: Vec<TerminalRowLayout>,
}

pub type PanelActionCallback = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

/// Native GPUI terminal panel view ready to be embedded in `NexoShellView` (`BottomPanel`).
pub struct TerminalPanelView {
    pub manager: TerminalManager,
    pub theme: Theme,
    pub theme_id: ThemeId,
    pub focus_handle: FocusHandle,
    maximized: bool,
    on_toggle_maximize: Option<PanelActionCallback>,
    on_close_panel: Option<PanelActionCallback>,
    is_selecting: bool,
    last_layout: Option<TerminalLayoutSnapshot>,
    pump_active: bool,
    pump_sleeping_slow: bool,
    pump_epoch: u64,
}

impl TerminalPanelView {
    pub fn new(
        service: Option<Arc<dyn TerminalService>>,
        working_directory: Option<PathBuf>,
        theme_id: ThemeId,
        theme: Theme,
        focus_handle: FocusHandle,
    ) -> Self {
        Self {
            manager: TerminalManager::new(service, working_directory),
            theme,
            theme_id,
            focus_handle,
            maximized: false,
            on_toggle_maximize: None,
            on_close_panel: None,
            is_selecting: false,
            last_layout: None,
            pump_active: false,
            pump_sleeping_slow: false,
            pump_epoch: 0,
        }
    }

    pub fn set_panel_callbacks(
        &mut self,
        on_toggle_maximize: Option<PanelActionCallback>,
        on_close_panel: Option<PanelActionCallback>,
    ) {
        self.on_toggle_maximize = on_toggle_maximize;
        self.on_close_panel = on_close_panel;
    }

    pub fn set_maximized(&mut self, maximized: bool, cx: &mut Context<Self>) {
        if self.maximized != maximized {
            self.maximized = maximized;
            cx.notify();
        }
    }

    pub fn set_theme(&mut self, theme_id: ThemeId, theme: Theme, cx: &mut Context<Self>) {
        self.theme_id = theme_id;
        self.theme = theme;
        cx.notify();
    }

    pub fn set_working_directory(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.manager.set_working_directory(path);
        cx.notify();
    }

    pub fn open_shell(&mut self, shell: TerminalShell, cx: &mut Context<Self>) {
        if self.manager.open_session(shell).is_ok() {
            self.ensure_event_pump(cx);
        }
        cx.notify();
    }

    pub fn ensure_default_session(&mut self, cx: &mut Context<Self>) {
        if self.manager.session_count() == 0 && self.manager.open_default_session().is_ok() {
            self.ensure_event_pump(cx);
        }
        cx.notify();
    }

    pub fn close_tab(&mut self, id: TerminalId, cx: &mut Context<Self>) {
        let _ = self.manager.close_session(id);
        if !self.manager.needs_event_pump() {
            self.pump_active = false;
            self.pump_sleeping_slow = false;
            self.pump_epoch = self.pump_epoch.wrapping_add(1);
        } else {
            self.ensure_event_pump(cx);
        }
        cx.notify();
    }

    pub fn shutdown(&mut self, cx: &mut Context<Self>) {
        self.manager.shutdown();
        self.pump_active = false;
        self.pump_sleeping_slow = false;
        self.pump_epoch = self.pump_epoch.wrapping_add(1);
        cx.notify();
    }

    fn ensure_event_pump(&mut self, cx: &mut Context<Self>) {
        if !self.manager.needs_event_pump() {
            self.pump_active = false;
            self.pump_sleeping_slow = false;
            self.pump_epoch = self.pump_epoch.wrapping_add(1);
            return;
        }
        let initial_delay = self
            .manager
            .next_poll_delay(std::time::Instant::now())
            .unwrap_or(TERMINAL_POLL_INTERVAL);
        let needs_fast_wake = initial_delay <= TERMINAL_POLL_INTERVAL;
        if self.pump_active && (!self.pump_sleeping_slow || !needs_fast_wake) {
            return;
        }
        self.pump_active = true;
        self.pump_sleeping_slow = !needs_fast_wake;
        self.pump_epoch = self.pump_epoch.wrapping_add(1);
        let epoch = self.pump_epoch;
        cx.spawn(async move |this, cx| {
            let mut delay = initial_delay;
            loop {
                cx.background_executor().timer(delay).await;
                let next_delay = this
                    .update(cx, |view, cx| {
                        if view.pump_epoch != epoch {
                            return None;
                        }
                        let now = std::time::Instant::now();
                        let changed = view.manager.poll_and_refresh_at(now);
                        if changed {
                            cx.notify();
                        }
                        let next = view.manager.next_poll_delay(now);
                        match next {
                            Some(d) => {
                                view.pump_sleeping_slow = d > TERMINAL_POLL_INTERVAL;
                            }
                            None => {
                                view.pump_active = false;
                                view.pump_sleeping_slow = false;
                            }
                        }
                        next
                    })
                    .ok()
                    .flatten();
                match next_delay {
                    Some(d) => delay = d,
                    None => break,
                }
            }
        })
        .detach();
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(selected) = self.manager.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected));
            self.manager.clear_selection();
            cx.notify();
            true
        } else {
            false
        }
    }

    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let _ = self.manager.paste_text(&text);
            self.ensure_event_pump(cx);
            cx.notify();
        }
    }

    fn cell_point_for_position(&self, pt: Point<Pixels>) -> Option<TerminalCellPoint> {
        let layout = self.last_layout.as_ref()?;
        if layout.rows.is_empty() {
            return None;
        }
        let rel_y = (f32::from(pt.y - layout.text_top)).max(0.0);
        let row_idx = ((rel_y / layout.line_height).floor() as usize).min(layout.rows.len() - 1);
        let row = &layout.rows[row_idx];
        let rel_x = (pt.x - layout.text_left).max(px(0.0));
        let byte = row.shaped.closest_index_for_x(rel_x);
        let col = byte_to_col(&row.col_to_byte, byte);
        Some(TerminalCellPoint {
            row_id: row.row_id,
            col,
        })
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle);
        if let Some(point) = self.cell_point_for_position(ev.position) {
            self.is_selecting = true;
            self.manager.begin_selection(point, ev.modifiers.shift);
            cx.notify();
        }
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting
            && let Some(point) = self.cell_point_for_position(ev.position)
        {
            self.manager.update_selection(point);
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_scroll_wheel(&mut self, ev: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line_h = self
            .last_layout
            .as_ref()
            .map_or(DEFAULT_TERMINAL_LINE_HEIGHT, |l| l.line_height);
        let delta_y = f32::from(ev.delta.pixel_delta(px(line_h)).y);
        if delta_y.abs() > 0.01 {
            let lines = (delta_y / line_h).round() as isize;
            let lines = if lines == 0 {
                if delta_y > 0.0 { 1 } else { -1 }
            } else {
                lines
            };
            self.manager.scroll_lines(lines);
            self.manager.poll_and_refresh();
            self.ensure_event_pump(cx);
            cx.notify();
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let mods = ev.keystroke.modifiers;
        let key_str = ev.keystroke.key.as_str();

        // Preserve shell-level navigation, panel toggle, and command shortcuts.
        if is_shell_passthrough_key(key_str, mods.control, mods.alt, mods.shift) {
            return;
        }

        if mods.control && !mods.alt && !mods.platform {
            if key_str == "c" {
                cx.stop_propagation();
                if mods.shift {
                    self.copy_selection(cx);
                } else {
                    match self.manager.handle_ctrl_c() {
                        CtrlCOutcome::Copied(text) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                            cx.notify();
                        }
                        CtrlCOutcome::SentInterrupt | CtrlCOutcome::NoOp => {
                            cx.notify();
                        }
                    }
                }
                return;
            }
            if key_str == "v" {
                cx.stop_propagation();
                self.paste_clipboard(cx);
                return;
            }
        }

        if self.manager.active_session_id().is_none() {
            return;
        }

        let term_mods = TerminalModifiers {
            control: mods.control,
            alt: mods.alt,
            shift: mods.shift,
        };

        if let Some(mapped) = map_named_terminal_key(key_str) {
            cx.stop_propagation();
            let _ = self.manager.send_key(mapped, term_mods);
            self.ensure_event_pump(cx);
            cx.notify();
            return;
        }

        if (mods.control || mods.alt)
            && !mods.platform
            && let Some(ch) = single_char_from_key(key_str, ev.keystroke.key_char.as_deref())
        {
            cx.stop_propagation();
            let _ = self.manager.send_key(TerminalKey::Character(ch), term_mods);
            self.ensure_event_pump(cx);
            cx.notify();
            return;
        }

        // GPUI on Windows reports VK_SPACE as "space" without a key_char.
        let text = ev
            .keystroke
            .key_char
            .as_deref()
            .or_else(|| (key_str == "space").then_some(" "));
        if !mods.control
            && !mods.alt
            && !mods.platform
            && let Some(text) = text
            && !text.is_empty()
            && !text.chars().any(char::is_control)
        {
            cx.stop_propagation();
            let _ = self.manager.send_text(text);
            self.ensure_event_pump(cx);
            cx.notify();
        }
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme.tokens;
        let tabs = self.manager.tabs();

        div()
            .h(px(30.0))
            .px(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .bg(t.bg_surface.to_gpui())
            .border_b_1()
            .border_color(t.border_subtle.to_gpui())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .overflow_hidden()
                    .children(tabs.into_iter().enumerate().map(|(ix, tab)| {
                        let status_color = match tab.state {
                            TerminalState::Running => t.status_success.to_gpui(),
                            TerminalState::Opening | TerminalState::Closing => {
                                t.status_warning.to_gpui()
                            }
                            TerminalState::Failed(_) => t.status_danger.to_gpui(),
                            TerminalState::Exited { .. } | TerminalState::Closed => {
                                t.fg_muted.to_gpui()
                            }
                        };
                        let id = tab.id;
                        div()
                            .id(("terminal-session-tab", ix))
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .bg(if tab.active {
                                t.bg_elevated.to_gpui()
                            } else {
                                t.bg_subtle.to_gpui()
                            })
                            .text_color(if tab.active {
                                t.fg_primary.to_gpui()
                            } else {
                                t.fg_secondary.to_gpui()
                            })
                            .hover(|s| s.bg(t.bg_hover.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                                    this.manager.select_session(id);
                                    this.ensure_event_pump(cx);
                                    w.focus(&this.focus_handle);
                                    cx.notify();
                                }),
                            )
                            .child(div().size(px(6.0)).rounded(px(3.0)).bg(status_color))
                            .child(tab.title)
                            .child(
                                div()
                                    .id(("terminal-session-close", ix))
                                    .px(px(3.0))
                                    .rounded(px(3.0))
                                    .text_color(t.fg_muted.to_gpui())
                                    .hover(|s| {
                                        s.bg(t.bg_hover.to_gpui())
                                            .text_color(t.fg_primary.to_gpui())
                                    })
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                            cx.stop_propagation();
                                            this.close_tab(id, cx);
                                        }),
                                    )
                                    .child("×"),
                            )
                    }))
                    .child(self.shell_launch_button(
                        "term-new-ps",
                        "+ PowerShell",
                        TerminalShell::PowerShell,
                        cx,
                    ))
                    .child(self.shell_launch_button(
                        "term-new-cmd",
                        "+ CMD",
                        TerminalShell::Cmd,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .when_some(self.manager.active_session_state(), |row, state| {
                        row.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.fg_muted.to_gpui())
                                .child(describe_terminal_state(state)),
                        )
                    })
                    .when(self.on_toggle_maximize.is_some(), |row| {
                        row.child(self.toolbar_icon_button(
                            "term-maximize",
                            "icons/chevron-up.svg",
                            self.maximized,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                if let Some(cb) = this.on_toggle_maximize.clone() {
                                    cb(w, cx);
                                }
                            }),
                        ))
                    })
                    .when(self.on_close_panel.is_some(), |row| {
                        row.child(self.toolbar_icon_button(
                            "term-close-panel",
                            "icons/close.svg",
                            false,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                if let Some(cb) = this.on_close_panel.clone() {
                                    cb(w, cx);
                                }
                            }),
                        ))
                    }),
            )
    }

    fn shell_launch_button(
        &self,
        id: &'static str,
        label: &'static str,
        shell: TerminalShell,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = &self.theme.tokens;
        div()
            .id(id)
            .px(px(8.0))
            .py(px(3.0))
            .rounded(px(4.0))
            .cursor_pointer()
            .text_size(px(11.5))
            .bg(t.bg_subtle.to_gpui())
            .text_color(t.fg_secondary.to_gpui())
            .hover(|s| {
                s.bg(t.bg_hover.to_gpui())
                    .text_color(t.fg_primary.to_gpui())
            })
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                    this.open_shell(shell, cx);
                    w.focus(&this.focus_handle);
                }),
            )
            .child(label)
    }

    fn toolbar_icon_button(
        &self,
        id: &'static str,
        icon_path: &'static str,
        active: bool,
        on_click: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let t = &self.theme.tokens;
        div()
            .id(id)
            .size(px(22.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(if active {
                t.bg_elevated.to_gpui()
            } else {
                t.bg_surface.to_gpui()
            })
            .hover(|s| s.bg(t.bg_hover.to_gpui()))
            .on_mouse_up(MouseButton::Left, on_click)
            .child(svg().path(icon_path).size(px(13.0)).text_color(if active {
                t.accent_primary.to_gpui()
            } else {
                t.fg_secondary.to_gpui()
            }))
    }

    fn render_empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme.tokens;
        let cwd_text = self
            .manager
            .working_directory()
            .map(|p| format!("Directorio inicial: {}", p.display()))
            .unwrap_or_else(|| "Abre un workspace para iniciar la terminal en su raíz.".into());

        div()
            .flex_1()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .bg(t.bg_canvas.to_gpui())
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(t.fg_primary.to_gpui())
                    .child("Sin sesiones de terminal activas"),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.fg_secondary.to_gpui())
                    .child(cwd_text),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.0))
                    .child(self.primary_launch_button(
                        "empty-open-ps",
                        "Abrir PowerShell",
                        TerminalShell::PowerShell,
                        true,
                        cx,
                    ))
                    .child(self.primary_launch_button(
                        "empty-open-cmd",
                        "Abrir CMD",
                        TerminalShell::Cmd,
                        false,
                        cx,
                    )),
            )
    }

    fn primary_launch_button(
        &self,
        id: &'static str,
        label: &'static str,
        shell: TerminalShell,
        primary: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = &self.theme.tokens;
        div()
            .id(id)
            .px(px(12.0))
            .py(px(6.0))
            .rounded(px(4.0))
            .cursor_pointer()
            .text_size(px(12.0))
            .bg(if primary {
                t.accent_primary.to_gpui()
            } else {
                t.bg_elevated.to_gpui()
            })
            .text_color(if primary {
                t.fg_inverse.to_gpui()
            } else {
                t.fg_primary.to_gpui()
            })
            .hover(|s| {
                s.bg(if primary {
                    t.accent_primary_hover.to_gpui()
                } else {
                    t.bg_hover.to_gpui()
                })
            })
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                    this.open_shell(shell, cx);
                    w.focus(&this.focus_handle);
                }),
            )
            .child(label)
    }
}

impl Focusable for TerminalPanelView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalPanelView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme.tokens;
        let has_sessions = self.manager.session_count() > 0;
        let notice = self.manager.notice().map(str::to_owned);

        div()
            .id("nexo-terminal-panel")
            .key_context("NexoTerminal")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg_canvas.to_gpui())
            .child(self.render_toolbar(cx))
            .when_some(notice, |root, msg| {
                root.child(
                    div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .bg(t.bg_subtle.to_gpui())
                        .border_b_1()
                        .border_color(t.status_warning.to_gpui())
                        .text_size(px(11.5))
                        .text_color(t.fg_primary.to_gpui())
                        .child(msg)
                        .child(
                            div()
                                .id("term-dismiss-notice")
                                .px(px(6.0))
                                .cursor_pointer()
                                .text_color(t.fg_muted.to_gpui())
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                        this.manager.clear_notice();
                                        cx.notify();
                                    }),
                                )
                                .child("Cerrar"),
                        ),
                )
            })
            .child(if has_sessions {
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .size_full()
                    .overflow_hidden()
                    .cursor(CursorStyle::IBeam)
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                    .on_mouse_move(cx.listener(Self::on_mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
                    .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
                    .child(TerminalCanvas { panel: cx.entity() })
                    .into_any_element()
            } else {
                self.render_empty_state(cx).into_any_element()
            })
    }
}

struct TerminalCanvas {
    panel: Entity<TerminalPanelView>,
}

struct TerminalPrepaint {
    text_left: Pixels,
    text_top: Pixels,
    line_height: f32,
    rows: Vec<TerminalRowLayout>,
    quads: Vec<PaintQuad>,
}

impl IntoElement for TerminalCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TerminalCanvas {
    type RequestLayoutState = ();
    type PrepaintState = TerminalPrepaint;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::Name("nexo-terminal-canvas".into()))
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = gpui::relative(1.0).into();
        let id = window.request_layout(style, [], cx);
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let line_height = DEFAULT_TERMINAL_LINE_HEIGHT;
        let font_size = px(DEFAULT_TERMINAL_FONT_SIZE);
        let mut base_font = window.text_style().font();
        base_font.family = SharedString::from("Consolas");

        let probe_run = TextRun {
            len: 1,
            font: base_font.clone(),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let probe =
            window
                .text_system()
                .shape_line(SharedString::from("M"), font_size, &[probe_run], None);
        let cell_width = f32::from(probe.width).max(DEFAULT_TERMINAL_CELL_WIDTH);
        if f32::from(bounds.size.width) > PANEL_PADDING_X * 2.0 + cell_width * 2.0
            && f32::from(bounds.size.height) > PANEL_PADDING_Y * 2.0 + line_height
        {
            let avail_w =
                (f32::from(bounds.size.width) - PANEL_PADDING_X * 2.0 - 8.0).max(cell_width * 2.0);
            let avail_h = (f32::from(bounds.size.height) - PANEL_PADDING_Y * 2.0).max(line_height);
            let cols = ((avail_w / cell_width).floor() as u16).max(2);
            let rows_cap = ((avail_h / line_height).floor() as u16).max(1);

            self.panel.update(cx, |view, _| {
                view.manager.set_viewport_size(TerminalSize {
                    rows: rows_cap,
                    columns: cols,
                });
            });
        }

        let view = self.panel.read(cx);
        let t = &view.theme.tokens;
        let theme_id = view.theme_id;
        let focused = view.focus_handle.is_focused(window);
        let selection = view.manager.active_selection();
        let scroll_offset = view.manager.active_scroll_offset();
        let max_scroll = view.manager.active_max_scroll();
        let (visible_rows, cursor) = view.manager.active_visible_rows();

        let text_left = bounds.left() + px(PANEL_PADDING_X);
        let text_top = bounds.top() + px(PANEL_PADDING_Y);
        let mut quads = Vec::new();
        let mut shaped_rows = Vec::with_capacity(visible_rows.len());

        let sel_bounds = selection.filter(|s| !s.is_empty()).map(|s| s.normalized());

        for (visual_idx, row) in visible_rows.iter().enumerate() {
            let y = text_top + px(visual_idx as f32 * line_height);
            let (display, col_to_byte) = build_row_display(row);

            let mut runs: Vec<TextRun> = Vec::new();
            for (col_idx, cell) in row.cells.iter().enumerate() {
                if cell.width == 0 {
                    continue;
                }
                let style = resolve_cell_style(cell, theme_id, t);
                let byte_len = col_to_byte[col_idx + 1] - col_to_byte[col_idx];
                if byte_len == 0 {
                    continue;
                }
                if let Some(bg_rgba) = style.bg {
                    let x0 = text_left + px(col_idx as f32 * cell_width);
                    let w = px(f32::from(cell.width.max(1)) * cell_width);
                    quads.push(fill(
                        Bounds::new(point(x0, y), size(w, px(line_height))),
                        gpui::rgba(bg_rgba),
                    ));
                }

                let fg_hsla: Hsla = gpui::rgba(style.fg).into();
                let mut cell_font = base_font.clone();
                if style.bold {
                    cell_font.weight = FontWeight::BOLD;
                }
                if style.italic {
                    cell_font.style = FontStyle::Italic;
                }
                let underline = style.underline.then_some(UnderlineStyle {
                    color: Some(fg_hsla),
                    thickness: px(1.0),
                    wavy: false,
                });
                let strikethrough = style.strikeout.then_some(StrikethroughStyle {
                    color: Some(fg_hsla),
                    thickness: px(1.0),
                });

                if let Some(last) = runs.last_mut()
                    && last.color == fg_hsla
                    && last.font.weight == cell_font.weight
                    && last.font.style == cell_font.style
                    && last.underline.is_some() == underline.is_some()
                    && last.strikethrough.is_some() == strikethrough.is_some()
                {
                    last.len += byte_len;
                } else {
                    runs.push(TextRun {
                        len: byte_len,
                        font: cell_font,
                        color: fg_hsla,
                        background_color: None,
                        underline,
                        strikethrough,
                    });
                }
            }

            let shaped = window.text_system().shape_line(
                SharedString::from(display),
                font_size,
                &runs,
                None,
            );

            if let Some((sel_start, sel_end)) = sel_bounds
                && row.id >= sel_start.row_id
                && row.id <= sel_end.row_id
                && !row.cells.is_empty()
            {
                let start_col = if row.id == sel_start.row_id {
                    sel_start.col.min(row.cells.len())
                } else {
                    0
                };
                let end_col = if row.id == sel_end.row_id {
                    sel_end.col.min(row.cells.len())
                } else {
                    row.cells.len()
                };
                if end_col > start_col {
                    let b0 = col_to_byte[start_col];
                    let b1 = col_to_byte[end_col];
                    let x0 = text_left + shaped.x_for_index(b0);
                    let x1 = text_left + shaped.x_for_index(b1);
                    if x1 > x0 {
                        quads.push(fill(
                            Bounds::from_corners(point(x0, y), point(x1, y + px(line_height))),
                            t.bg_selection.to_gpui(),
                        ));
                    }
                }
            }

            if scroll_offset == 0
                && let Some(cur) = cursor
                && cur.visible
                && usize::from(cur.row) == visual_idx
            {
                let col_clamped = usize::from(cur.column).min(row.cells.len());
                let byte = col_to_byte[col_clamped];
                let caret_x = text_left + shaped.x_for_index(byte);
                let caret_w = if focused {
                    px(cell_width.max(2.0))
                } else {
                    px(2.0)
                };
                quads.push(fill(
                    Bounds::new(
                        point(caret_x, y + px(1.0)),
                        size(caret_w, px(line_height - 2.0)),
                    ),
                    t.accent_primary.to_gpui(),
                ));
            }

            shaped_rows.push(TerminalRowLayout {
                row_id: row.id,
                col_to_byte,
                shaped,
            });
        }

        let h = f32::from(bounds.size.height);
        let w = f32::from(bounds.size.width);
        if max_scroll > 0 && h >= 4.0 && w >= 10.0 {
            let track_x = bounds.right() - px(8.0);
            let total = (visible_rows.len() + max_scroll).max(1) as f32;
            let thumb_h = ((visible_rows.len() as f32 / total) * h).clamp(20.0_f32.min(h), h);
            let ratio = 1.0 - (scroll_offset as f32 / max_scroll as f32);
            let thumb_y = bounds.top() + px(ratio * (h - thumb_h));
            quads.push(fill(
                Bounds::new(point(track_x, thumb_y), size(px(6.0), px(thumb_h))),
                t.border_strong.to_gpui(),
            ));
        }

        TerminalPrepaint {
            text_left,
            text_top,
            line_height,
            rows: shaped_rows,
            quads,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for quad in prepaint.quads.drain(..) {
            window.paint_quad(quad);
        }
        for (idx, row) in prepaint.rows.iter().enumerate() {
            let y = prepaint.text_top + px(idx as f32 * prepaint.line_height);
            let _ = row.shaped.paint(
                point(prepaint.text_left, y),
                px(prepaint.line_height),
                window,
                cx,
            );
        }
        self.panel.update(cx, |view, _| {
            view.last_layout = Some(TerminalLayoutSnapshot {
                text_left: prepaint.text_left,
                text_top: prepaint.text_top,
                line_height: prepaint.line_height,
                rows: prepaint.rows.clone(),
            });
        });
    }
}

fn byte_to_col(col_to_byte: &[usize], byte: usize) -> usize {
    col_to_byte
        .iter()
        .position(|&b| b >= byte)
        .unwrap_or_else(|| col_to_byte.len().saturating_sub(1))
}

fn is_shell_passthrough_key(key: &str, ctrl: bool, alt: bool, _shift: bool) -> bool {
    if ctrl && !alt && matches!(key, "j" | "q" | "p" | "b") {
        return true;
    }
    if ctrl && alt && key == "b" {
        return true;
    }
    matches!(key, "f1" | "f6")
}

fn map_named_terminal_key(key: &str) -> Option<TerminalKey> {
    match key {
        "enter" => Some(TerminalKey::Enter),
        "backspace" => Some(TerminalKey::Backspace),
        "tab" => Some(TerminalKey::Tab),
        "escape" => Some(TerminalKey::Escape),
        "up" => Some(TerminalKey::Up),
        "down" => Some(TerminalKey::Down),
        "left" => Some(TerminalKey::Left),
        "right" => Some(TerminalKey::Right),
        "home" => Some(TerminalKey::Home),
        "end" => Some(TerminalKey::End),
        "insert" => Some(TerminalKey::Insert),
        "delete" => Some(TerminalKey::Delete),
        "pageup" => Some(TerminalKey::PageUp),
        "pagedown" => Some(TerminalKey::PageDown),
        "f2" => Some(TerminalKey::Function(2)),
        "f3" => Some(TerminalKey::Function(3)),
        "f4" => Some(TerminalKey::Function(4)),
        "f5" => Some(TerminalKey::Function(5)),
        "f7" => Some(TerminalKey::Function(7)),
        "f8" => Some(TerminalKey::Function(8)),
        "f9" => Some(TerminalKey::Function(9)),
        "f10" => Some(TerminalKey::Function(10)),
        "f11" => Some(TerminalKey::Function(11)),
        "f12" => Some(TerminalKey::Function(12)),
        _ => None,
    }
}

fn single_char_from_key(key: &str, key_char: Option<&str>) -> Option<char> {
    if let Some(raw) = key_char {
        let mut chars = raw.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            return Some(ch);
        }
    }
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) => Some(ch),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_mapping_preserves_shell_shortcuts_and_terminal_navigation() {
        assert!(is_shell_passthrough_key("j", true, false, false));
        assert!(is_shell_passthrough_key("f6", false, false, false));
        assert!(is_shell_passthrough_key("f1", false, false, false));
        assert!(!is_shell_passthrough_key("c", true, false, false));

        assert_eq!(map_named_terminal_key("enter"), Some(TerminalKey::Enter));
        assert_eq!(map_named_terminal_key("up"), Some(TerminalKey::Up));
        assert_eq!(
            map_named_terminal_key("f12"),
            Some(TerminalKey::Function(12))
        );
        assert_eq!(map_named_terminal_key("f1"), None);
        assert_eq!(byte_to_col(&[0, 3, 3, 4], 3), 1);
        assert_eq!(single_char_from_key("c", Some("c")), Some('c'));
    }

    #[test]
    fn gpui_terminal_renders_scrollback_and_handles_heights_and_resize() {
        use gpui::{Application, WindowBounds, WindowOptions};
        use nexo_contracts::terminal::{
            TerminalAttributes, TerminalCell, TerminalColor, TerminalCursor, TerminalError,
            TerminalEvent, TerminalFrame, TerminalInput, TerminalOpen, TerminalRow,
            TerminalViewport,
        };
        use std::sync::{
            Mutex,
            mpsc::{self, Receiver, SyncSender},
        };

        struct MockUiTerminalService {
            tx: SyncSender<TerminalEvent>,
            rx: Mutex<Option<Receiver<TerminalEvent>>>,
            inputs: Mutex<Vec<(TerminalId, TerminalInput)>>,
            resizes: Mutex<Vec<(TerminalId, TerminalSize)>>,
            snapshots: Mutex<Vec<(TerminalId, TerminalViewport, u64)>>,
            closed: Mutex<Vec<TerminalId>>,
            next_id: Mutex<u64>,
        }

        impl MockUiTerminalService {
            fn new() -> Arc<Self> {
                let (tx, rx) = mpsc::sync_channel(32);
                Arc::new(Self {
                    tx,
                    rx: Mutex::new(Some(rx)),
                    inputs: Mutex::new(Vec::new()),
                    resizes: Mutex::new(Vec::new()),
                    snapshots: Mutex::new(Vec::new()),
                    closed: Mutex::new(Vec::new()),
                    next_id: Mutex::new(1),
                })
            }

            fn push_snapshot(&self, id: TerminalId, req_id: u64, size: TerminalSize) {
                let make_row = |row_id: u64, text: &str| TerminalRow {
                    id: row_id,
                    cells: text
                        .chars()
                        .map(|ch| TerminalCell {
                            text: ch.to_string(),
                            width: 1,
                            foreground: TerminalColor::Default,
                            background: TerminalColor::Default,
                            attributes: TerminalAttributes::default(),
                        })
                        .collect(),
                    wraps_to_next: false,
                };
                let _ = self.tx.try_send(TerminalEvent::Snapshot {
                    id,
                    request_id: req_id,
                    frame: TerminalFrame {
                        revision: 2,
                        size,
                        oldest_history_row: Some(1),
                        cursor: Some(TerminalCursor {
                            row: 1,
                            column: 4,
                            visible: true,
                        }),
                        rows: vec![
                            make_row(41, "Windows PowerShell"),
                            make_row(42, "PS C:\\repo> "),
                        ],
                    },
                });
            }
        }

        impl TerminalService for MockUiTerminalService {
            fn take_events(&self) -> Option<Receiver<TerminalEvent>> {
                self.rx.lock().unwrap().take()
            }

            fn open(&self, _request: TerminalOpen) -> Result<TerminalId, TerminalError> {
                let mut next = self.next_id.lock().unwrap();
                let id = TerminalId(*next);
                *next += 1;
                Ok(id)
            }

            fn input(&self, id: TerminalId, input: TerminalInput) -> Result<(), TerminalError> {
                self.inputs.lock().unwrap().push((id, input));
                Ok(())
            }

            fn resize(&self, id: TerminalId, size: TerminalSize) -> Result<(), TerminalError> {
                self.resizes.lock().unwrap().push((id, size));
                Ok(())
            }

            fn snapshot(
                &self,
                id: TerminalId,
                viewport: TerminalViewport,
                request_id: u64,
            ) -> Result<(), TerminalError> {
                self.snapshots
                    .lock()
                    .unwrap()
                    .push((id, viewport, request_id));
                Ok(())
            }

            fn state(&self, _id: TerminalId) -> Result<TerminalState, TerminalError> {
                Ok(TerminalState::Running)
            }

            fn close(&self, id: TerminalId) -> Result<(), TerminalError> {
                self.closed.lock().unwrap().push(id);
                Ok(())
            }

            fn shutdown(&self) -> Result<(), TerminalError> {
                Ok(())
            }
        }

        struct BottomContainer {
            panel: Entity<TerminalPanelView>,
            panel_height: f32,
            panel_visible: bool,
        }

        impl Render for BottomContainer {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                if !self.panel_visible {
                    return div().w(px(1000.0)).h(px(600.0)).into_any_element();
                }
                div()
                    .w(px(1000.0))
                    .h(px(self.panel_height))
                    .flex()
                    .flex_col()
                    .child(div().h(px(32.0)))
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(0.0))
                            .overflow_hidden()
                            .child(self.panel.clone()),
                    )
                    .into_any_element()
            }
        }

        let service = MockUiTerminalService::new();
        let panic_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let panic_capture = panic_slot.clone();
        let svc_for_app = service.clone();

        Application::new().run(move |cx| {
            let bounds = Bounds::centered(None, size(px(1000.0), px(600.0)), cx);
            let container_slot: Arc<Mutex<Option<Entity<BottomContainer>>>> =
                Arc::new(Mutex::new(None));
            let container_capture = container_slot.clone();
            let panel_slot: Arc<Mutex<Option<Entity<TerminalPanelView>>>> =
                Arc::new(Mutex::new(None));
            let panel_capture = panel_slot.clone();

            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    move |_win, cx| {
                        let fh = cx.focus_handle();
                        let panel = cx.new(|_| {
                            TerminalPanelView::new(
                                Some(svc_for_app.clone()),
                                Some(PathBuf::from("C:\\repo")),
                                ThemeId::Obsidian,
                                Theme::builtin(ThemeId::Obsidian),
                                fh,
                            )
                        });
                        *panel_capture.lock().unwrap() = Some(panel.clone());
                        let root = cx.new(|_| BottomContainer {
                            panel,
                            panel_height: 240.0,
                            panel_visible: true,
                        });
                        *container_capture.lock().unwrap() = Some(root.clone());
                        root
                    },
                )
                .expect("open terminal test window");

            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let container = container_slot.lock().unwrap().take().unwrap();
                let panel = panel_slot.lock().unwrap().take().unwrap();
                cx.update_window(window.into(), |_, window, cx| {
                    // 1. Open PowerShell session and deliver prompt + scrollback.
                    panel.update(cx, |view, cx| {
                        view.open_shell(TerminalShell::PowerShell, cx);
                    });
                    let id = panel.read(cx).manager.active_session_id().unwrap();
                    let req = service.snapshots.lock().unwrap().last().unwrap().2;
                    service.push_snapshot(
                        id,
                        req,
                        TerminalSize {
                            rows: 24,
                            columns: 80,
                        },
                    );
                    panel.update(cx, |view, _| {
                        assert!(view.manager.poll_and_refresh());
                    });

                    // Draw at normal bottom-panel height (240px) — previously panicked with min=20.0, max=1.0!
                    let _ = window.draw(cx);

                    // Verify canvas resized PTY away from 0x0 and rendered non-zero layout + prompt text.
                    let vp_normal = panel.read(cx).manager.viewport_size();
                    assert!(
                        vp_normal.rows >= 6 && vp_normal.columns >= 60,
                        "got {vp_normal:?}"
                    );
                    assert!(!service.resizes.lock().unwrap().is_empty());
                    let last_layout = panel.read(cx).last_layout.as_ref().expect("layout painted");
                    assert_eq!(last_layout.rows.len(), 2);
                    assert!(f32::from(last_layout.rows[1].shaped.width) > 0.0);

                    let mut expected = Vec::new();
                    for ch in "node --version".chars() {
                        let (key, key_char) = if ch == ' ' {
                            ("space".into(), None)
                        } else {
                            (ch.to_string(), Some(ch.to_string()))
                        };
                        let event = KeyDownEvent {
                            keystroke: gpui::Keystroke {
                                key,
                                key_char,
                                modifiers: gpui::Modifiers::default(),
                            },
                            is_held: false,
                        };
                        panel.update(cx, |view, cx| view.on_key_down(&event, window, cx));
                        expected.push((id, TerminalInput::Text(ch.to_string())));
                    }
                    for (key_char, modifiers, is_held, sends_space) in [
                        (
                            Some(" ".to_owned()),
                            gpui::Modifiers::default(),
                            false,
                            true,
                        ),
                        (
                            None,
                            gpui::Modifiers {
                                shift: true,
                                ..Default::default()
                            },
                            true,
                            true,
                        ),
                        (
                            None,
                            gpui::Modifiers {
                                control: true,
                                ..Default::default()
                            },
                            false,
                            false,
                        ),
                        (
                            None,
                            gpui::Modifiers {
                                alt: true,
                                ..Default::default()
                            },
                            false,
                            false,
                        ),
                        (
                            None,
                            gpui::Modifiers {
                                platform: true,
                                ..Default::default()
                            },
                            false,
                            false,
                        ),
                    ] {
                        let event = KeyDownEvent {
                            keystroke: gpui::Keystroke {
                                key: "space".into(),
                                key_char,
                                modifiers,
                            },
                            is_held,
                        };
                        panel.update(cx, |view, cx| view.on_key_down(&event, window, cx));
                        if sends_space {
                            expected.push((id, TerminalInput::Text(" ".into())));
                        }
                    }
                    assert_eq!(*service.inputs.lock().unwrap(), expected);

                    // 2. Test extreme collapsed container & exact canvas heights 0, 1, 19, 20 px with active scrollback offset.
                    panel.update(cx, |view, _| {
                        view.manager.scroll_lines(5);
                    });
                    for h in [
                        0.0_f32,
                        1.0,
                        19.0,
                        20.0,
                        32.0 + 0.0,
                        32.0 + 30.0 + 1.0,
                        32.0 + 30.0 + 19.0,
                        32.0 + 30.0 + 20.0,
                    ] {
                        container.update(cx, |root, _| {
                            root.panel_height = h;
                        });
                        let _ = window.draw(cx);
                    }
                    panel.update(cx, |view, _| {
                        view.manager.scroll_to_bottom();
                    });

                    // 3. Maximize (540px) and restore (240px), checking viewport resize tracks container.
                    container.update(cx, |root, _| {
                        root.panel_height = 540.0;
                    });
                    panel.update(cx, |view, cx| {
                        view.set_maximized(true, cx);
                    });
                    let _ = window.draw(cx);
                    let vp_max = panel.read(cx).manager.viewport_size();
                    assert!(
                        vp_max.rows > vp_normal.rows,
                        "max {vp_max:?} > normal {vp_normal:?}"
                    );

                    container.update(cx, |root, _| {
                        root.panel_height = 240.0;
                    });
                    panel.update(cx, |view, cx| {
                        view.set_maximized(false, cx);
                    });
                    let _ = window.draw(cx);
                    assert_eq!(panel.read(cx).manager.viewport_size(), vp_normal);

                    // 4. Hide and restore panel, open second tab (CMD), close sessions cleanly.
                    container.update(cx, |root, _| {
                        root.panel_visible = false;
                    });
                    let _ = window.draw(cx);
                    container.update(cx, |root, _| {
                        root.panel_visible = true;
                    });
                    panel.update(cx, |view, cx| {
                        view.open_shell(TerminalShell::Cmd, cx);
                    });
                    let _ = window.draw(cx);
                    assert_eq!(panel.read(cx).manager.session_count(), 2);

                    let id2 = panel.read(cx).manager.active_session_id().unwrap();
                    panel.update(cx, |view, cx| {
                        view.close_tab(id, cx);
                        view.close_tab(id2, cx);
                    });
                    let _ = window.draw(cx);
                    assert_eq!(panel.read(cx).manager.session_count(), 0);
                })
                .unwrap();
            }));

            if let Err(err) = res {
                let msg = err
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| err.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_else(|| "panic inside gpui terminal test".to_owned());
                *panic_capture.lock().unwrap() = Some(msg);
            }
            cx.quit();
        });

        if let Some(msg) = panic_slot.lock().unwrap().take() {
            panic!("{msg}");
        }
    }
}
