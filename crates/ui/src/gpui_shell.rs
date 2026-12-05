//! Native GPUI shell renderer for Nexo IDE (`A-010`).

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use gpui::{
    AnyElement, App, Application, Bounds, ClipboardItem, Context, Div, Entity, FocusHandle,
    Focusable, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, SharedString, Stateful, Window, WindowBounds, WindowOptions, actions, deferred, div,
    prelude::*, px, size, svg,
};

use crate::assets::{NexoAssets, icon_for_filename};
use crate::explorer::{
    ExplorerState, InMemoryWorkspaceBackend, WorkspaceBackend, WorkspaceEntryKind,
    fetch_directory_snapshot, normalize_rel_display,
};
use crate::gpui_editor::{EditorView, bind_editor_keys};
use crate::shell::{
    ACTIVITY_RAIL_WIDTH, BottomTab, FocusZone, MIN_EDITOR_WIDTH, SPLITTER_HIT_PX,
    STATUS_BAR_HEIGHT, ShellState, SidebarView, SplitterTarget, TITLE_BAR_HEIGHT,
};
use crate::tabs::{
    DocumentSyncState, ReloadCompletionEffect, SaveCompletionEffect, TabId, TabManager,
    describe_service_error,
};
use crate::theme::Theme;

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
        SaveActiveFile,
        CloseActiveTab,
        NextDocumentTab,
        PrevDocumentTab,
        EscapeOverlay,
        TreeUp,
        TreeDown,
        TreeLeft,
        TreeRight,
        TreeHome,
        TreeEnd,
        TreeOpen,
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

#[derive(Clone, Debug)]
enum ContextMenuTarget {
    ExplorerRow {
        path: PathBuf,
        kind: WorkspaceEntryKind,
    },
    RecoverySnapshot {
        previous_path: PathBuf,
    },
    DocumentTab {
        tab_id: TabId,
    },
}

#[derive(Clone, Debug)]
struct ContextMenuState {
    position: Point<Pixels>,
    target: ContextMenuTarget,
}

pub struct NexoShellView {
    state: ShellState,
    theme: Theme,
    handles: ZoneFocusHandles,
    backend: Arc<dyn WorkspaceBackend>,
    explorer: ExplorerState,
    tabs: TabManager,
    editors: HashMap<TabId, Entity<EditorView>>,
    context_menu: Option<ContextMenuState>,
    status_notice: Option<String>,
    dragging: Option<DragSplitter>,
    resize_events: usize,
}

impl NexoShellView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend: Arc<dyn WorkspaceBackend> = InMemoryWorkspaceBackend::demo_workspace();
        Self::new_with_backend(backend, window, cx)
    }

    pub fn new_with_backend(
        backend: Arc<dyn WorkspaceBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut state = ShellState::default();
        let vp = window.viewport_size();
        state.apply_viewport(f32::from(vp.width), f32::from(vp.height));
        let theme = Theme::builtin(state.theme_id);
        let handles = ZoneFocusHandles::new(cx);
        let explorer = ExplorerState::new(backend.workspace_name());

        let mut view = Self {
            state,
            theme,
            handles,
            backend,
            explorer,
            tabs: TabManager::new(),
            editors: HashMap::new(),
            context_menu: None,
            status_notice: None,
            dragging: None,
            resize_events: 0,
        };
        view.refresh_explorer_dir(PathBuf::new(), cx);
        view.refresh_explorer_dir(PathBuf::from("src"), cx);
        view.open_workspace_file(PathBuf::from("README.md"), false, true, cx);
        view.focus_active_zone(window, cx);
        view
    }

    fn active_editor(&self) -> Option<&Entity<EditorView>> {
        let id = self.tabs.active?;
        self.editors.get(&id)
    }

    fn focus_active_zone(&self, window: &mut Window, cx: &App) {
        if self.state.focus_zone == FocusZone::EditorArea
            && let Some(editor) = self.active_editor()
        {
            window.focus(&editor.read(cx).focus_handle);
            return;
        }
        window.focus(self.handles.handle_for(self.state.focus_zone));
    }

    fn refresh_explorer_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.explorer.loading_dir = Some(dir.clone());
        let backend = self.backend.clone();
        let task_dir = dir.clone();
        let task = cx
            .background_spawn(async move { fetch_directory_snapshot(backend.as_ref(), &task_dir) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok((entries, recoveries)) => {
                        view.explorer
                            .apply_directory_listing(&dir, entries, recoveries);
                    }
                    Err(err) => {
                        view.explorer.loading_dir = None;
                        view.explorer.last_error = Some(describe_service_error(&err).to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn mount_editor_tab(
        &mut self,
        title: String,
        relative_path: Option<PathBuf>,
        text: String,
        read_only_recovery: bool,
        focus_editor: bool,
        cx: &mut Context<Self>,
    ) -> TabId {
        let (tab_id, created) =
            self.tabs
                .open_tab(title, relative_path, Some(text.clone()), read_only_recovery);
        if created {
            let focus_handle = cx.focus_handle().tab_index(3).tab_stop(true);
            let theme = self.theme.clone();
            let editor = cx.new(|_| {
                if read_only_recovery {
                    EditorView::new_read_only(&text, theme, focus_handle)
                } else {
                    EditorView::new(&text, theme, focus_handle)
                }
            });
            cx.observe(&editor, move |this, ed, cx| {
                let dirty = ed.read(cx).model.is_dirty();
                this.tabs.set_dirty_status(tab_id, dirty);
                cx.notify();
            })
            .detach();
            self.editors.insert(tab_id, editor);
        }
        if focus_editor {
            self.state.focus_zone = FocusZone::EditorArea;
        }
        cx.notify();
        tab_id
    }

    fn open_workspace_file(
        &mut self,
        rel: PathBuf,
        read_only_recovery: bool,
        focus_editor: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = self.tabs.find_by_path(&rel) {
            self.tabs.activate(existing);
            if focus_editor {
                self.state.focus_zone = FocusZone::EditorArea;
            }
            cx.notify();
            return;
        }

        let Some(open_seq) = self.tabs.begin_open(&rel) else {
            return;
        };
        let backend = self.backend.clone();
        let req_path = rel.clone();
        let task = cx.background_spawn(async move { backend.read(&req_path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(opened) => {
                        if !view.tabs.finish_open(&rel, open_seq) {
                            return;
                        }
                        let title = opened
                            .relative_path
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| normalize_rel_display(&opened.relative_path));
                        view.explorer.last_error = None;
                        view.mount_editor_tab(
                            title,
                            Some(opened.relative_path),
                            opened.text,
                            read_only_recovery,
                            focus_editor,
                            cx,
                        );
                    }
                    Err(err) => {
                        view.tabs.cancel_pending_open(&rel);
                        let msg = describe_service_error(&err).to_string();
                        view.explorer.last_error = Some(msg.clone());
                        view.status_notice = Some(msg);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_tab(&mut self, tab_id: TabId, close_after: bool, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.get(&tab_id).cloned() else {
            return;
        };
        let req = match editor.read_with(cx, |ed, _| {
            self.tabs.begin_save(tab_id, &ed.model, close_after)
        }) {
            Ok(req) => req,
            Err(msg) => {
                self.status_notice = Some(msg.into());
                cx.notify();
                return;
            }
        };
        self.status_notice = Some(format!(
            "Guardando {} (rev {})…",
            normalize_rel_display(&req.relative_path),
            req.expected_revision.0
        ));
        cx.notify();

        let backend = self.backend.clone();
        let save_path = req.relative_path.clone();
        let baseline = req.baseline_text.clone();
        let sent_text = req.sent_text.clone();
        let task =
            cx.background_spawn(async move { backend.save(&save_path, &baseline, sent_text) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                let effect = if let Some(ed_entity) = view.editors.get(&req.tab_id).cloned() {
                    ed_entity.update(cx, |ed, cx| {
                        let eff = view.tabs.complete_save(&req, result, Some(&mut ed.model));
                        cx.notify();
                        eff
                    })
                } else {
                    view.tabs.complete_save(&req, result, None)
                };
                match effect {
                    SaveCompletionEffect::IgnoredStale => return,
                    SaveCompletionEffect::SavedClean {
                        close_tab,
                        recovery,
                    } => {
                        let rec_display = normalize_rel_display(&recovery);
                        view.status_notice = Some(format!("Guardado · respaldo: {rec_display}"));
                        let parent = req
                            .relative_path
                            .parent()
                            .unwrap_or(Path::new(""))
                            .to_path_buf();
                        view.refresh_explorer_dir(parent, cx);
                        if close_tab {
                            view.force_close_tab(req.tab_id, cx);
                            return;
                        }
                    }
                    SaveCompletionEffect::SavedWithSubsequentEdits { recovery } => {
                        let rec_display = normalize_rel_display(&recovery);
                        view.status_notice = Some(format!(
                            "Guardada rev {}; hay cambios posteriores sin guardar · respaldo: {rec_display}",
                            req.expected_revision.0
                        ));
                        let parent = req
                            .relative_path
                            .parent()
                            .unwrap_or(Path::new(""))
                            .to_path_buf();
                        view.refresh_explorer_dir(parent, cx);
                    }
                    SaveCompletionEffect::Failed { cause, recovery } => {
                        let has_recovery = recovery.is_some();
                        view.status_notice = Some(match recovery {
                            Some(rec) => format!(
                                "Error al guardar · recuperación: {}",
                                normalize_rel_display(&rec)
                            ),
                            None => describe_service_error(&cause).to_string(),
                        });
                        if has_recovery {
                            let parent = req
                                .relative_path
                                .parent()
                                .unwrap_or(Path::new(""))
                                .to_path_buf();
                            view.refresh_explorer_dir(parent, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reload_tab_from_disk(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.get(&tab_id).cloned() else {
            return;
        };
        let req = match editor.read_with(cx, |ed, _| self.tabs.begin_reload(tab_id, &ed.model)) {
            Ok(req) => req,
            Err(msg) => {
                self.status_notice = Some(msg.into());
                cx.notify();
                return;
            }
        };
        let backend = self.backend.clone();
        let req_path = req.relative_path.clone();
        let task = cx.background_spawn(async move { backend.read(&req_path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                let effect = if let Some(ed_entity) = view.editors.get(&req.tab_id).cloned() {
                    ed_entity.update(cx, |ed, cx| {
                        let eff = view.tabs.complete_reload(&req, result, Some(&mut ed.model));
                        cx.notify();
                        eff
                    })
                } else {
                    view.tabs.complete_reload(&req, result, None)
                };
                match effect {
                    ReloadCompletionEffect::IgnoredStale => return,
                    ReloadCompletionEffect::ReplacedBuffer { .. } => {
                        view.status_notice = Some("Archivo recargado desde disco.".into());
                    }
                    ReloadCompletionEffect::PreservedLocalEditsOnRevisionChange => {
                        view.status_notice = Some(
                            "Se conservaron tus ediciones recientes frente a la recarga.".into(),
                        );
                    }
                    ReloadCompletionEffect::Failed { cause } => {
                        view.status_notice = Some(describe_service_error(&cause).to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn request_close_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        if let Some(rel) = self.tabs.tab(tab_id).and_then(|t| t.relative_path.clone()) {
            self.tabs.cancel_pending_open(&rel);
        }
        let dirty = self
            .editors
            .get(&tab_id)
            .is_some_and(|ed| ed.read(cx).model.is_dirty());
        if self.tabs.request_close(tab_id, dirty) {
            self.editors.remove(&tab_id);
        }
        cx.notify();
    }

    fn force_close_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        if let Some(rel) = self.tabs.tab(tab_id).and_then(|t| t.relative_path.clone()) {
            self.tabs.cancel_pending_open(&rel);
        }
        self.tabs.force_close(tab_id);
        self.editors.remove(&tab_id);
        cx.notify();
    }

    fn close_other_tabs(&mut self, keep_id: TabId, cx: &mut Context<Self>) {
        let others: Vec<TabId> = self
            .tabs
            .tabs
            .iter()
            .filter(|t| t.id != keep_id)
            .map(|t| t.id)
            .collect();
        for id in others {
            let dirty = self
                .editors
                .get(&id)
                .is_some_and(|ed| ed.read(cx).model.is_dirty());
            let saving = self.tabs.tab(id).is_some_and(|t| t.is_saving);
            if !dirty && !saving {
                self.tabs.force_close(id);
                self.editors.remove(&id);
            } else {
                self.tabs.request_close(id, dirty);
                break;
            }
        }
        cx.notify();
    }

    fn on_toggle_primary(
        &mut self,
        _: &TogglePrimarySidebar,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.toggle_primary_sidebar();
        self.focus_active_zone(w, cx);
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
        self.focus_active_zone(w, cx);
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
        self.focus_active_zone(w, cx);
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
        self.focus_active_zone(w, cx);
        log::info!(target: "nexo_shell", "focus_next zone={:?}", next);
        cx.notify();
    }

    fn on_focus_prev_zone(&mut self, _: &FocusPrevZone, w: &mut Window, cx: &mut Context<Self>) {
        let prev = self.state.cycle_focus(false);
        self.focus_active_zone(w, cx);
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

    fn on_save_active(&mut self, _: &SaveActiveFile, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.active {
            self.save_tab(id, false, cx);
        }
    }

    fn on_close_active_tab(&mut self, _: &CloseActiveTab, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.active {
            self.request_close_tab(id, cx);
        }
    }

    fn on_next_doc_tab(&mut self, _: &NextDocumentTab, w: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.cycle_tab(true).is_some() {
            self.focus_active_zone(w, cx);
            cx.notify();
        }
    }

    fn on_prev_doc_tab(&mut self, _: &PrevDocumentTab, w: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.cycle_tab(false).is_some() {
            self.focus_active_zone(w, cx);
            cx.notify();
        }
    }

    fn on_escape_overlay(&mut self, _: &EscapeOverlay, w: &mut Window, cx: &mut Context<Self>) {
        let mut closed = false;
        if self.context_menu.take().is_some() {
            closed = true;
        }
        if self.tabs.close_prompt.is_some() {
            self.tabs.cancel_close_prompt();
            closed = true;
        }
        if closed {
            self.focus_active_zone(w, cx);
            cx.notify();
        }
    }

    fn on_tree_up(&mut self, _: &TreeUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar == SidebarView::Explorer {
            self.explorer.move_selection(-1);
            cx.notify();
        }
    }

    fn on_tree_down(&mut self, _: &TreeDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar == SidebarView::Explorer {
            self.explorer.move_selection(1);
            cx.notify();
        }
    }

    fn on_tree_home(&mut self, _: &TreeHome, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar == SidebarView::Explorer {
            self.explorer.move_selection_edge(false);
            cx.notify();
        }
    }

    fn on_tree_end(&mut self, _: &TreeEnd, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar == SidebarView::Explorer {
            self.explorer.move_selection_edge(true);
            cx.notify();
        }
    }

    fn on_tree_left(&mut self, _: &TreeLeft, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar != SidebarView::Explorer {
            return;
        }
        if let Some(row) = self.explorer.selected_row().cloned() {
            if row.kind == WorkspaceEntryKind::Directory && row.expanded {
                self.explorer.collapse_dir(&row.relative_path);
            } else if let Some(parent) = row.relative_path.parent()
                && !parent.as_os_str().is_empty()
            {
                self.explorer.selected_path = Some(parent.to_path_buf());
            }
            cx.notify();
        }
    }

    fn on_tree_right(&mut self, _: &TreeRight, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar != SidebarView::Explorer {
            return;
        }
        if let Some(row) = self.explorer.selected_row().cloned()
            && row.kind == WorkspaceEntryKind::Directory
        {
            self.explorer.expand_dir(&row.relative_path);
            if !self.explorer.has_loaded_dir(&row.relative_path) {
                self.refresh_explorer_dir(row.relative_path, cx);
            }
            cx.notify();
        }
    }

    fn on_tree_open(&mut self, _: &TreeOpen, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_sidebar != SidebarView::Explorer {
            return;
        }
        if let Some(row) = self.explorer.selected_row().cloned() {
            self.activate_explorer_row(row.relative_path, row.kind, cx);
        }
    }

    fn activate_explorer_row(
        &mut self,
        path: PathBuf,
        kind: WorkspaceEntryKind,
        cx: &mut Context<Self>,
    ) {
        self.explorer.selected_path = Some(path.clone());
        match kind {
            WorkspaceEntryKind::Directory => {
                let expanded = self.explorer.toggle_dir(&path);
                if expanded && !self.explorer.has_loaded_dir(&path) {
                    self.refresh_explorer_dir(path, cx);
                } else {
                    cx.notify();
                }
            }
            WorkspaceEntryKind::File | WorkspaceEntryKind::Symlink | WorkspaceEntryKind::Other => {
                self.open_workspace_file(path, false, true, cx);
            }
        }
    }

    fn cycle_theme(&mut self, cx: &mut Context<Self>) {
        self.state.theme_id = self.state.theme_id.next();
        self.theme = Theme::builtin(self.state.theme_id);
        let next_theme = self.theme.clone();
        for editor in self.editors.values() {
            let cloned = next_theme.clone();
            editor.update(cx, |ed, cx| ed.set_theme(cloned, cx));
        }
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
                            this.focus_active_zone(w, cx);
                            cx.notify();
                        }),
                    ))
                    .child(self.icon_toggle_button(
                        "toggle-bottom",
                        "icons/panel-bottom.svg",
                        bottom_open,
                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                            this.state.toggle_bottom_panel();
                            this.focus_active_zone(w, cx);
                            cx.notify();
                        }),
                    ))
                    .child(self.icon_toggle_button(
                        "toggle-right",
                        "icons/panel-right.svg",
                        secondary_open,
                        cx.listener(|this, _: &MouseUpEvent, w, cx| {
                            this.state.toggle_secondary_sidebar();
                            this.focus_active_zone(w, cx);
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
                        this.focus_active_zone(w, cx);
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
                    this.focus_active_zone(w, cx);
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

    fn render_small_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<SharedString>,
        primary: bool,
        danger: bool,
        on_click: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let t = &self.theme.tokens;
        let bg = if danger {
            t.status_danger.to_gpui()
        } else if primary {
            t.accent_primary.to_gpui()
        } else {
            t.bg_surface.to_gpui()
        };
        let fg = if danger || primary {
            t.fg_inverse.to_gpui()
        } else {
            t.fg_primary.to_gpui()
        };
        div()
            .id(id)
            .px(px(8.))
            .py(px(3.))
            .rounded(px(4.))
            .bg(bg)
            .border_1()
            .border_color(if primary || danger {
                bg
            } else {
                t.border_strong.to_gpui()
            })
            .text_size(px(11.))
            .text_color(fg)
            .cursor_pointer()
            .hover(|s| {
                if primary {
                    s.bg(t.accent_primary_hover.to_gpui())
                } else {
                    s.bg(t.bg_hover.to_gpui())
                }
            })
            .on_mouse_up(MouseButton::Left, on_click)
            .child(label.into())
    }

    fn render_primary_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let width = self.state.clamped_primary_width();
        let view = self.state.active_sidebar;
        let header_actions = div().flex().flex_row().items_center().gap(px(4.)).when(
            view == SidebarView::Explorer,
            |row| {
                row.child(self.icon_toggle_button(
                    "explorer-refresh",
                    "icons/refresh.svg",
                    false,
                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                        this.refresh_explorer_dir(PathBuf::new(), cx);
                        this.refresh_explorer_dir(PathBuf::from("src"), cx);
                        this.focus_active_zone(w, cx);
                        cx.notify();
                    }),
                ))
            },
        );

        let body = if view == SidebarView::Explorer {
            self.render_explorer_body(cx)
        } else {
            let hint = match view {
                SidebarView::Explorer => "",
                SidebarView::Search => "Búsqueda global disponible tras C-021 / A-021.",
                SidebarView::Git => "Control de código fuente disponible tras C-031 / A-031.",
                SidebarView::Debug => "Sesiones DAP disponibles tras C-051 / A-051.",
                SidebarView::Extensions => {
                    "Extensiones WASM locales disponibles tras C-052 / A-052."
                }
                SidebarView::Settings => {
                    "Usa Ctrl+Shift+T o la barra superior para cambiar de tema."
                }
            };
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
                )
                .into_any_element()
        };

        self.zone_frame(
            FocusZone::PrimarySidebar,
            div()
                .id("primary-sidebar")
                .key_context("NexoExplorer")
                .track_focus(&self.handles.primary)
                .on_action(cx.listener(Self::on_tree_up))
                .on_action(cx.listener(Self::on_tree_down))
                .on_action(cx.listener(Self::on_tree_left))
                .on_action(cx.listener(Self::on_tree_right))
                .on_action(cx.listener(Self::on_tree_home))
                .on_action(cx.listener(Self::on_tree_end))
                .on_action(cx.listener(Self::on_tree_open))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, w, cx| {
                        this.state.focus_zone = FocusZone::PrimarySidebar;
                        this.focus_active_zone(w, cx);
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
                .child(view.title())
                .child(header_actions),
        )
        .child(body)
        .into_any_element()
    }

    fn render_explorer_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let rows = self.explorer.visible_rows.clone();
        let selected = self.explorer.selected_path.clone();
        let recoveries = self.explorer.recovery_items.clone();
        let show_rec = self.explorer.show_recovery;

        let mut tree = div()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .flex()
            .flex_col()
            .py(px(4.));

        tree = tree.child(
            div()
                .px(px(10.))
                .py(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .text_size(px(11.))
                .text_color(t.fg_secondary.to_gpui())
                .child(
                    svg()
                        .path("icons/folder-open.svg")
                        .size(px(14.))
                        .text_color(t.accent_primary.to_gpui()),
                )
                .child(SharedString::from(
                    self.explorer.workspace_name.to_uppercase(),
                )),
        );

        if let Some(err) = &self.explorer.last_error {
            tree = tree.child(
                div()
                    .mx(px(8.))
                    .my(px(4.))
                    .p(px(6.))
                    .rounded(px(4.))
                    .bg(t.bg_canvas.to_gpui())
                    .border_1()
                    .border_color(t.status_danger.to_gpui())
                    .text_size(px(11.))
                    .text_color(t.fg_primary.to_gpui())
                    .child(SharedString::from(err.clone())),
            );
        }

        for (idx, row) in rows.into_iter().enumerate() {
            let is_selected = selected.as_ref() == Some(&row.relative_path);
            let is_dir = row.kind == WorkspaceEntryKind::Directory;
            let is_symlink = row.kind == WorkspaceEntryKind::Symlink;
            let row_icon = match row.kind {
                WorkspaceEntryKind::Directory => {
                    if row.expanded {
                        "icons/folder-open.svg"
                    } else {
                        "icons/folder.svg"
                    }
                }
                WorkspaceEntryKind::Symlink => "icons/git-branch.svg",
                _ => icon_for_filename(&row.name),
            };
            let icon_color = if is_dir {
                t.accent_primary.to_gpui()
            } else if is_symlink {
                t.status_warning.to_gpui()
            } else {
                t.fg_secondary.to_gpui()
            };
            let row_path = row.relative_path.clone();
            let row_kind = row.kind;
            let ctx_path = row.relative_path.clone();
            let ctx_kind = row.kind;

            tree = tree.child(
                div()
                    .id(("explorer-row", idx))
                    .h(px(24.))
                    .pl(px(10.0 + row.depth as f32 * 14.0))
                    .pr(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.))
                    .cursor_pointer()
                    .bg(if is_selected {
                        t.bg_selection.to_gpui()
                    } else {
                        t.bg_surface.to_gpui()
                    })
                    .border_l_2()
                    .border_color(if is_selected {
                        t.accent_primary.to_gpui()
                    } else {
                        t.bg_surface.to_gpui()
                    })
                    .hover(|s| s.bg(t.bg_hover.to_gpui()))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                            this.context_menu = None;
                            this.state.focus_zone = FocusZone::PrimarySidebar;
                            this.activate_explorer_row(row_path.clone(), row_kind, cx);
                            this.focus_active_zone(w, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.explorer.selected_path = Some(ctx_path.clone());
                            this.context_menu = Some(ContextMenuState {
                                position: ev.position,
                                target: ContextMenuTarget::ExplorerRow {
                                    path: ctx_path.clone(),
                                    kind: ctx_kind,
                                },
                            });
                            cx.notify();
                        }),
                    )
                    .when(is_dir, |r| {
                        r.child(
                            svg()
                                .path(if row.expanded {
                                    "icons/chevron-down.svg"
                                } else {
                                    "icons/chevron-right.svg"
                                })
                                .size(px(12.))
                                .text_color(t.fg_muted.to_gpui()),
                        )
                    })
                    .child(svg().path(row_icon).size(px(14.)).text_color(icon_color))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .text_size(px(12.))
                            .text_color(if is_symlink {
                                t.fg_muted.to_gpui()
                            } else {
                                t.fg_primary.to_gpui()
                            })
                            .child(SharedString::from(row.name)),
                    ),
            );
        }

        let mut container = div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .justify_between()
            .child(tree);

        if !recoveries.is_empty() {
            let rec_count = recoveries.len();
            let mut rec_panel = div()
                .w_full()
                .border_t_1()
                .border_color(t.border_subtle.to_gpui())
                .bg(t.bg_subtle.to_gpui())
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("recovery-toggle")
                        .px(px(10.))
                        .py(px(6.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .hover(|s| s.bg(t.bg_hover.to_gpui()))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                this.explorer.show_recovery = !this.explorer.show_recovery;
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.))
                                .child(
                                    svg()
                                        .path("icons/warning.svg")
                                        .size(px(13.))
                                        .text_color(t.status_warning.to_gpui()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(t.fg_secondary.to_gpui())
                                        .child(format!("Recuperación ({rec_count})")),
                                ),
                        )
                        .child(
                            svg()
                                .path(if show_rec {
                                    "icons/chevron-down.svg"
                                } else {
                                    "icons/chevron-right.svg"
                                })
                                .size(px(12.))
                                .text_color(t.fg_muted.to_gpui()),
                        ),
                );

            if show_rec {
                for (ix, item) in recoveries.into_iter().enumerate() {
                    let prev_open = item.previous_path.clone();
                    let prev_ctx = item.previous_path.clone();
                    let label = normalize_rel_display(&item.dir_path);
                    rec_panel = rec_panel.child(
                        div()
                            .id(("recovery-item", ix))
                            .px(px(12.))
                            .py(px(4.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.bg_hover.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                    this.context_menu = None;
                                    if item.has_previous {
                                        this.open_workspace_file(prev_open.clone(), true, true, cx);
                                    }
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    this.context_menu = Some(ContextMenuState {
                                        position: ev.position,
                                        target: ContextMenuTarget::RecoverySnapshot {
                                            previous_path: prev_ctx.clone(),
                                        },
                                    });
                                    cx.notify();
                                }),
                            )
                            .child(
                                svg()
                                    .path("icons/file.svg")
                                    .size(px(13.))
                                    .text_color(t.status_warning.to_gpui()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .text_size(px(11.))
                                    .text_color(t.fg_primary.to_gpui())
                                    .child(SharedString::from(label)),
                            ),
                    );
                }
            }

            container = container.child(rec_panel);
        }

        container.into_any_element()
    }

    fn render_editor_area(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme.tokens;
        let active_tab = self.tabs.active_tab().cloned();
        let active_editor = self.active_editor().cloned();

        let mut tab_strip = div()
            .h(px(34.))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .overflow_hidden()
            .bg(t.bg_subtle.to_gpui())
            .border_b_1()
            .border_color(t.border_subtle.to_gpui());

        for (ix, tab) in self.tabs.tabs.iter().enumerate() {
            let is_active = self.tabs.active == Some(tab.id);
            let is_dirty = self
                .editors
                .get(&tab.id)
                .is_some_and(|ed| ed.read(cx).model.is_dirty());
            let has_alert = matches!(
                tab.sync_state,
                DocumentSyncState::ExternalConflict { .. } | DocumentSyncState::SaveFailed { .. }
            );
            let tab_id_click = tab.id;
            let tab_id_close = tab.id;
            let tab_id_ctx = tab.id;
            let title_text = if tab.is_read_only_recovery {
                format!("{} [Solo lectura · Recup.]", tab.title)
            } else {
                tab.title.clone()
            };

            tab_strip = tab_strip.child(
                div()
                    .id(("doc-tab", ix))
                    .h_full()
                    .px(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .bg(if is_active {
                        t.bg_surface.to_gpui()
                    } else {
                        t.bg_subtle.to_gpui()
                    })
                    .border_t_2()
                    .border_r_1()
                    .border_color(if is_active {
                        if has_alert {
                            t.status_danger.to_gpui()
                        } else {
                            t.accent_primary.to_gpui()
                        }
                    } else {
                        t.border_subtle.to_gpui()
                    })
                    .hover(|s| s.bg(t.bg_hover.to_gpui()))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                            this.context_menu = None;
                            this.tabs.activate(tab_id_click);
                            this.state.focus_zone = FocusZone::EditorArea;
                            this.focus_active_zone(w, cx);
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.tabs.activate(tab_id_ctx);
                            this.context_menu = Some(ContextMenuState {
                                position: ev.position,
                                target: ContextMenuTarget::DocumentTab { tab_id: tab_id_ctx },
                            });
                            cx.notify();
                        }),
                    )
                    .child(
                        svg()
                            .path(icon_for_filename(&tab.title))
                            .size(px(14.))
                            .text_color(if tab.is_read_only_recovery {
                                t.status_warning.to_gpui()
                            } else if is_active {
                                t.accent_primary.to_gpui()
                            } else {
                                t.fg_muted.to_gpui()
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(if is_active {
                                t.fg_primary.to_gpui()
                            } else {
                                t.fg_secondary.to_gpui()
                            })
                            .child(SharedString::from(title_text)),
                    )
                    .when(is_dirty, |row| {
                        row.child(
                            div()
                                .text_size(px(10.))
                                .text_color(t.status_warning.to_gpui())
                                .child("●"),
                        )
                    })
                    .when(has_alert, |row| {
                        row.child(
                            svg()
                                .path("icons/warning.svg")
                                .size(px(12.))
                                .text_color(t.status_danger.to_gpui()),
                        )
                    })
                    .child(
                        div()
                            .id(("tab-close", ix))
                            .w(px(16.))
                            .h(px(16.))
                            .rounded(px(3.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(t.bg_selection.to_gpui()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.request_close_tab(tab_id_close, cx);
                                }),
                            )
                            .child(
                                svg()
                                    .path("icons/close.svg")
                                    .size(px(11.))
                                    .text_color(t.fg_muted.to_gpui()),
                            ),
                    ),
            );
        }

        let breadcrumb = match (&active_tab, &active_editor) {
            (Some(tab), Some(ed_entity)) => {
                let ed = ed_entity.read(cx);
                let rev = ed.model.revision().0;
                let lines = ed.model.line_count();
                let path_label = tab.display_subtitle();
                let mut text = if tab.is_read_only_recovery {
                    format!(
                        "{} › {} [SOLO LECTURA · Copia de recuperación .nexo-save-*] · {lines} líneas",
                        self.explorer.workspace_name, path_label
                    )
                } else {
                    format!(
                        "{} › {} · Ropey rev {rev} · {lines} líneas",
                        self.explorer.workspace_name, path_label
                    )
                };
                if let Some(rec) = &tab.latest_recovery_path {
                    text.push_str(&format!(" · respaldo: {}", normalize_rel_display(rec)));
                }
                text
            }
            _ => format!("{} › Sin pestañas activas", self.explorer.workspace_name),
        };

        let mut frame = self
            .zone_frame(
                FocusZone::EditorArea,
                div()
                    .id("editor-area")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, w, cx| {
                            this.state.focus_zone = FocusZone::EditorArea;
                            this.focus_active_zone(w, cx);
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
            .child(tab_strip)
            .child(
                div()
                    .h(px(24.))
                    .px(px(12.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(t.border_subtle.to_gpui())
                    .text_size(px(11.))
                    .text_color(t.fg_muted.to_gpui())
                    .child(SharedString::from(breadcrumb)),
            );

        if let Some(banner) = active_tab
            .as_ref()
            .and_then(|tab| self.render_document_banner(tab, cx))
        {
            frame = frame.child(banner);
        }

        let viewport = match active_editor {
            Some(editor) => div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .child(editor)
                .into_any_element(),
            None => div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .text_size(px(13.))
                .text_color(t.fg_secondary.to_gpui())
                .child("Selecciona un archivo en el explorador para abrirlo.")
                .child(self.render_small_button(
                    "reopen-readme",
                    "Abrir README.md",
                    true,
                    false,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        this.open_workspace_file(PathBuf::from("README.md"), false, true, cx);
                    }),
                ))
                .into_any_element(),
        };

        frame.child(viewport).into_any_element()
    }

    fn render_document_banner(
        &self,
        tab: &crate::tabs::DocumentTab,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = &self.theme.tokens;
        if tab.is_read_only_recovery
            && !matches!(
                tab.sync_state,
                DocumentSyncState::ExternalConflict { .. } | DocumentSyncState::SaveFailed { .. }
            )
        {
            let tab_id = tab.id;
            let rec_path = tab.relative_path.clone();
            return Some(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(6.))
                    .bg(t.bg_elevated.to_gpui())
                    .border_b_1()
                    .border_color(t.status_warning.to_gpui())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                svg()
                                    .path("icons/warning.svg")
                                    .size(px(14.))
                                    .text_color(t.status_warning.to_gpui()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t.fg_primary.to_gpui())
                                    .child("Copia de recuperación (.nexo-save-*) en solo lectura. Puedes seleccionar y copiar sin modificar el archivo."),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(self.render_small_button(
                                "rec-copy-text",
                                "Copiar todo",
                                false,
                                false,
                                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                    if let Some(ed) = this.editors.get(&tab_id) {
                                        let content = ed.read(cx).model.text().to_string();
                                        cx.write_to_clipboard(ClipboardItem::new_string(content));
                                        this.status_notice = Some(
                                            "Contenido de recuperación copiado al portapapeles."
                                                .into(),
                                        );
                                        cx.notify();
                                    }
                                }),
                            ))
                            .when_some(rec_path, |row, p| {
                                row.child(self.render_small_button(
                                    "rec-copy-path",
                                    "Copiar ruta",
                                    false,
                                    false,
                                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                        let s = normalize_rel_display(&p);
                                        cx.write_to_clipboard(ClipboardItem::new_string(s.clone()));
                                        this.status_notice = Some(format!("Ruta copiada: {s}"));
                                        cx.notify();
                                    }),
                                ))
                            }),
                    )
                    .into_any_element(),
            );
        }

        let (is_danger, message, recovery) = match &tab.sync_state {
            DocumentSyncState::ExternalConflict { message, recovery } => {
                (true, message.clone(), recovery.clone())
            }
            DocumentSyncState::SaveFailed {
                message, recovery, ..
            } => (true, message.clone(), recovery.clone()),
            _ => return None,
        };
        let accent = if is_danger {
            t.status_danger.to_gpui()
        } else {
            t.status_warning.to_gpui()
        };
        let tab_id = tab.id;
        let rec_copy = recovery.clone();
        let rec_open = recovery.clone();

        Some(
            div()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .bg(t.bg_elevated.to_gpui())
                .border_b_1()
                .border_color(accent)
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    svg()
                                        .path("icons/warning.svg")
                                        .size(px(15.))
                                        .text_color(accent),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.fg_primary.to_gpui())
                                        .child(SharedString::from(message)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .child(self.render_small_button(
                                    "banner-reload",
                                    "Recargar desde disco",
                                    false,
                                    false,
                                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                        this.reload_tab_from_disk(tab_id, cx);
                                    }),
                                ))
                                .child(self.render_small_button(
                                    "banner-retry",
                                    "Reintentar guardado",
                                    true,
                                    false,
                                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                        this.save_tab(tab_id, false, cx);
                                    }),
                                ))
                                .child(self.render_small_button(
                                    "banner-keep",
                                    "Conservar buffer",
                                    false,
                                    false,
                                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                        let dirty = this
                                            .editors
                                            .get(&tab_id)
                                            .is_some_and(|ed| ed.read(cx).model.is_dirty());
                                        this.tabs.keep_editor_version(tab_id, dirty);
                                        cx.notify();
                                    }),
                                )),
                        ),
                )
                .when_some(recovery, |banner, rec| {
                    let rec_text = normalize_rel_display(&rec);
                    banner.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .text_size(px(11.))
                            .text_color(t.status_warning.to_gpui())
                            .child(SharedString::from(format!(
                                "Ruta de recuperación segura: {rec_text}"
                            )))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(6.))
                                    .when_some(rec_open, |row, p| {
                                        row.child(self.render_small_button(
                                            "banner-open-rec",
                                            "Abrir recuperación",
                                            false,
                                            false,
                                            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                                this.open_workspace_file(p.clone(), true, true, cx);
                                            }),
                                        ))
                                    })
                                    .when_some(rec_copy, |row, p| {
                                        row.child(self.render_small_button(
                                            "banner-copy-rec",
                                            "Copiar ruta",
                                            false,
                                            false,
                                            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                                let s = normalize_rel_display(&p);
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    s.clone(),
                                                ));
                                                this.status_notice =
                                                    Some(format!("Ruta copiada: {s}"));
                                                cx.notify();
                                            }),
                                        ))
                                    }),
                            ),
                    )
                })
                .into_any_element(),
        )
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
                        this.focus_active_zone(w, cx);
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
                                    this.focus_active_zone(w, cx);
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
                                this.focus_active_zone(w, cx);
                                cx.notify();
                            }),
                        ))
                        .child(self.icon_toggle_button(
                            "bottom-close",
                            "icons/close.svg",
                            false,
                            cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                this.state.toggle_bottom_panel();
                                this.focus_active_zone(w, cx);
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
                        this.focus_active_zone(w, cx);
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
        let active_tab = self.tabs.active_tab();
        let (ln, col, eol, dirty_label) = match self.active_editor() {
            Some(editor) => {
                let ed = editor.read(cx);
                let (ln, col) = ed.model.cursor_display_coords();
                let dirty_text = if active_tab.is_some_and(|t| t.is_saving) {
                    "Guardando…"
                } else if ed.model.is_read_only()
                    || active_tab.is_some_and(|t| t.is_read_only_recovery)
                {
                    "Solo lectura (Recuperación)"
                } else if ed.model.is_dirty() {
                    "Modificado"
                } else {
                    "Guardado"
                };
                (ln, col, ed.model.line_ending().label(), dirty_text)
            }
            None => (1, 1, "LF", "Sin archivo"),
        };

        div()
            .id("status-bar")
            .track_focus(&self.handles.status)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, w, cx| {
                    this.state.focus_zone = FocusZone::StatusBar;
                    this.focus_active_zone(w, cx);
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
                    .child(format!("Foco: {}", self.state.focus_zone.label()))
                    .when_some(self.status_notice.clone(), |bar, notice| {
                        bar.child(
                            div()
                                .text_color(t.fg_primary.to_gpui())
                                .child(SharedString::from(notice)),
                        )
                    }),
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

    fn render_context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        type MenuClickHandler = Box<dyn Fn(&MouseUpEvent, &mut Window, &mut App) + 'static>;
        let menu = self.context_menu.clone()?;
        let t = &self.theme.tokens;

        let make_entry = |id: &'static str, label: &'static str, on_click: MenuClickHandler| {
            div()
                .id(id)
                .px(px(10.))
                .py(px(5.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(t.fg_primary.to_gpui())
                .hover(|s| s.bg(t.bg_hover.to_gpui()))
                .on_mouse_up(MouseButton::Left, on_click)
                .child(label)
        };

        let mut list = div()
            .w(px(210.))
            .p(px(4.))
            .rounded(px(6.))
            .bg(t.bg_elevated.to_gpui())
            .border_1()
            .border_color(t.border_strong.to_gpui())
            .flex()
            .flex_col()
            .gap(px(2.));

        match menu.target {
            ContextMenuTarget::ExplorerRow { path, kind } => {
                let p_open = path.clone();
                let p_refresh = if kind == WorkspaceEntryKind::Directory {
                    path.clone()
                } else {
                    path.parent().unwrap_or(Path::new("")).to_path_buf()
                };
                let p_copy = path.clone();
                list = list
                    .child(make_entry(
                        "ctx-open",
                        if kind == WorkspaceEntryKind::Directory {
                            "Expandir / Contraer"
                        } else {
                            "Abrir en pestaña"
                        },
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.activate_explorer_row(p_open.clone(), kind, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-refresh",
                        "Recargar carpeta",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.refresh_explorer_dir(p_refresh.clone(), cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-copy-path",
                        "Copiar ruta relativa",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            let rel = normalize_rel_display(&p_copy);
                            cx.write_to_clipboard(ClipboardItem::new_string(rel.clone()));
                            this.status_notice = Some(format!("Ruta copiada: {rel}"));
                            cx.notify();
                        })),
                    ));
            }
            ContextMenuTarget::RecoverySnapshot { previous_path } => {
                let p_open = previous_path.clone();
                let p_copy = previous_path.clone();
                list = list
                    .child(make_entry(
                        "ctx-rec-open",
                        "Abrir copia (solo lectura)",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.open_workspace_file(p_open.clone(), true, true, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-rec-copy",
                        "Copiar ruta de recuperación",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            let rel = normalize_rel_display(&p_copy);
                            cx.write_to_clipboard(ClipboardItem::new_string(rel.clone()));
                            this.status_notice = Some(format!("Ruta copiada: {rel}"));
                            cx.notify();
                        })),
                    ));
            }
            ContextMenuTarget::DocumentTab { tab_id } => {
                list = list
                    .child(make_entry(
                        "ctx-tab-save",
                        "Guardar (Ctrl+S)",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.save_tab(tab_id, false, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-tab-reload",
                        "Recargar desde disco",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.reload_tab_from_disk(tab_id, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-tab-close",
                        "Cerrar (Ctrl+W)",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.request_close_tab(tab_id, cx);
                        })),
                    ))
                    .child(make_entry(
                        "ctx-tab-close-others",
                        "Cerrar otras pestañas",
                        Box::new(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                            this.context_menu = None;
                            this.close_other_tabs(tab_id, cx);
                        })),
                    ));
            }
        }

        Some(
            div()
                .id("context-menu-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        this.context_menu = None;
                        cx.notify();
                    }),
                )
                .child(deferred(
                    div()
                        .absolute()
                        .left(menu.position.x)
                        .top(menu.position.y)
                        .child(list),
                ))
                .into_any_element(),
        )
    }

    fn render_close_prompt_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.tabs.close_prompt.clone()?;
        let t = &self.theme.tokens;
        let tab_id = prompt.tab_id;

        Some(
            div()
                .id("close-dirty-modal")
                .absolute()
                .inset_0()
                .bg(t.bg_scrim.to_gpui())
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .w(px(400.))
                        .max_w_full()
                        .p(px(16.))
                        .rounded(px(8.))
                        .bg(t.bg_elevated.to_gpui())
                        .border_1()
                        .border_color(t.border_strong.to_gpui())
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    svg()
                                        .path("icons/warning.svg")
                                        .size(px(18.))
                                        .text_color(t.status_warning.to_gpui()),
                                )
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .text_color(t.fg_primary.to_gpui())
                                        .child(SharedString::from(if prompt.save_in_flight {
                                            format!("Guardado en curso en {}", prompt.title)
                                        } else {
                                            format!("¿Guardar cambios en {}?", prompt.title)
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.fg_secondary.to_gpui())
                                .child(if prompt.save_in_flight {
                                    "Existe un guardado asíncrono pendiente. Espera a que termine o fuerza el cierre descartando el seguimiento."
                                } else {
                                    "Si cierras sin guardar, perderás las modificaciones pendientes en el editor."
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap(px(8.))
                                .child(self.render_small_button(
                                    "modal-cancel",
                                    "Cancelar",
                                    false,
                                    false,
                                    cx.listener(|this, _: &MouseUpEvent, w, cx| {
                                        this.tabs.cancel_close_prompt();
                                        this.focus_active_zone(w, cx);
                                        cx.notify();
                                    }),
                                ))
                                .child(self.render_small_button(
                                    "modal-discard",
                                    if prompt.save_in_flight {
                                        "Cerrar sin esperar"
                                    } else {
                                        "No guardar"
                                    },
                                    false,
                                    true,
                                    cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                                        this.force_close_tab(tab_id, cx);
                                        this.focus_active_zone(w, cx);
                                    }),
                                ))
                                .when(!prompt.save_in_flight, |row| {
                                    row.child(self.render_small_button(
                                        "modal-save",
                                        "Guardar",
                                        true,
                                        false,
                                        cx.listener(move |this, _: &MouseUpEvent, w, cx| {
                                            this.tabs.cancel_close_prompt();
                                            this.save_tab(tab_id, true, cx);
                                            this.focus_active_zone(w, cx);
                                        }),
                                    ))
                                }),
                        ),
                )
                .into_any_element(),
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
            .relative()
            .on_action(cx.listener(Self::on_toggle_primary))
            .on_action(cx.listener(Self::on_toggle_bottom))
            .on_action(cx.listener(Self::on_toggle_secondary))
            .on_action(cx.listener(Self::on_focus_next_zone))
            .on_action(cx.listener(Self::on_focus_prev_zone))
            .on_action(cx.listener(Self::on_tab_next))
            .on_action(cx.listener(Self::on_tab_prev))
            .on_action(cx.listener(Self::on_cycle_theme))
            .on_action(cx.listener(Self::on_save_active))
            .on_action(cx.listener(Self::on_close_active_tab))
            .on_action(cx.listener(Self::on_next_doc_tab))
            .on_action(cx.listener(Self::on_prev_doc_tab))
            .on_action(cx.listener(Self::on_escape_overlay))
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
            .children(self.render_context_menu(cx))
            .children(self.render_close_prompt_modal(cx))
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
                KeyBinding::new("ctrl-s", SaveActiveFile, None),
                KeyBinding::new("ctrl-w", CloseActiveTab, None),
                KeyBinding::new("ctrl-tab", NextDocumentTab, None),
                KeyBinding::new("ctrl-shift-tab", PrevDocumentTab, None),
                KeyBinding::new("escape", EscapeOverlay, None),
                KeyBinding::new("up", TreeUp, Some("NexoExplorer")),
                KeyBinding::new("down", TreeDown, Some("NexoExplorer")),
                KeyBinding::new("left", TreeLeft, Some("NexoExplorer")),
                KeyBinding::new("right", TreeRight, Some("NexoExplorer")),
                KeyBinding::new("home", TreeHome, Some("NexoExplorer")),
                KeyBinding::new("end", TreeEnd, Some("NexoExplorer")),
                KeyBinding::new("enter", TreeOpen, Some("NexoExplorer")),
                KeyBinding::new("ctrl-q", Quit, None),
            ]);
            bind_editor_keys(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());

            let mem_backend = InMemoryWorkspaceBackend::demo_workspace();
            let backend: Arc<dyn WorkspaceBackend> = mem_backend.clone();

            let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |window, cx| {
                        let backend_ref = backend.clone();
                        cx.new(move |cx| NexoShellView::new_with_backend(backend_ref, window, cx))
                    },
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
            });

            if let Some(secs) = auto_secs {
                let verify_win = window;
                let verify_backend = mem_backend.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    let _ = verify_win.update(cx, |root, window, cx| {
                        let z1 = root.state.cycle_focus(true);
                        root.focus_active_zone(window, cx);
                        root.cycle_theme(cx);
                        root.state.resize_splitter(SplitterTarget::PrimarySidebar, 300.0);
                        root.state.resize_splitter(SplitterTarget::BottomPanel, 250.0);
                        root.state.resize_splitter(SplitterTarget::SecondarySidebar, 360.0);
                        root.state.focus_zone = FocusZone::EditorArea;
                        root.open_workspace_file(PathBuf::from("src/editor.rs"), false, true, cx);
                        root.focus_active_zone(window, cx);
                        if let Some(ed) = root.active_editor().cloned() {
                            ed.update(cx, |ed, cx| {
                                let _ = ed.model.replace_text_utf16(None, "// 🚀 ñ áéíóú ");
                                let _ = ed.model.replace_and_mark_text_utf16(None, "nihongo", None);
                                let _ = ed.model.replace_text_utf16(None, "日本語");
                                ed.model.move_left(true);
                                let _ = ed.model.undo();
                                let _ = ed.model.redo();
                                cx.notify();
                            });
                        }
                        // Trigger dirty close modal then cancel cleanly
                        if let Some(active_id) = root.tabs.active {
                            root.request_close_tab(active_id, cx);
                        }
                        let modal_opened = root.tabs.close_prompt.is_some();
                        root.tabs.cancel_close_prompt();
                        // Trigger external modification conflict on save preserving modified buffer
                        if let Some(active_id) = root.tabs.active
                            && let Some(rel) = root.tabs.tab(active_id).and_then(|t| t.relative_path.clone())
                        {
                            verify_backend.simulate_external_modification(&rel, "// Modificado externamente\n");
                            root.save_tab(active_id, false, cx);
                        }
                        root.open_workspace_file(
                            PathBuf::from("src/.nexo-save-1042-0/previous"),
                            true,
                            false,
                            cx,
                        );
                        log::info!(
                            target: "nexo_shell",
                            "auto_verify_exercise focus={:?} theme={} rows={} recoveries={} modal_opened={}",
                            z1,
                            root.theme.id,
                            root.explorer.visible_rows.len(),
                            root.explorer.recovery_items.len(),
                            modal_opened
                        );
                        window.resize(size(px(900.0), px(680.0)));
                    });

                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;
                    let _ = verify_win.update(cx, |root, window, cx| {
                        let mut recovery_readonly_ok = false;
                        if let Some(rec_id) = root
                            .tabs
                            .find_by_path(Path::new("src/.nexo-save-1042-0/previous"))
                            && let Some(rec_ed) = root.editors.get(&rec_id).cloned()
                        {
                            rec_ed.update(cx, |ed, _| {
                                let before = ed.model.text().to_string();
                                let ro = ed.model.is_read_only();
                                let block_insert = ed.model.insert_text("hack").is_err();
                                let block_ime =
                                    ed.model.replace_and_mark_text_utf16(None, "x", None).is_err();
                                ed.model.select_all();
                                let can_copy = ed.model.selected_text().is_some();
                                recovery_readonly_ok = ro
                                    && block_insert
                                    && block_ime
                                    && can_copy
                                    && ed.model.text() == before;
                            });
                        }
                        if let Some(readme_id) = root.tabs.find_by_path(Path::new("README.md")) {
                            root.tabs.activate(readme_id);
                            root.state.focus_zone = FocusZone::EditorArea;
                            root.focus_active_zone(window, cx);
                        }
                        let dirty_preserved = root
                            .active_editor()
                            .is_some_and(|ed| ed.read(cx).model.is_dirty());
                        let conflict_detected = root.tabs.active_tab().is_some_and(|t| {
                            matches!(t.sync_state, DocumentSyncState::ExternalConflict { .. })
                        });
                        log::info!(
                            target: "nexo_shell",
                            "auto_verify_a012 tabs={} dirty_preserved={} conflict_detected={} recovery_readonly_ok={} recoveries={}",
                            root.tabs.tabs.len(),
                            dirty_preserved,
                            conflict_detected,
                            recovery_readonly_ok,
                            root.explorer.recovery_items.len()
                        );
                        cx.notify();
                    });

                    let wait_ms = secs.saturating_mul(1000).saturating_sub(700).max(500);
                    cx.background_executor()
                        .timer(Duration::from_millis(wait_ms))
                        .await;
                    log::info!(target: "nexo_shell", "auto_verify_complete_quitting");
                    let _ = cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
}
