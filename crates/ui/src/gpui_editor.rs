//! Virtualized native GPUI multi-line editor view (`A-011`).

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ScrollWheelEvent,
    ShapedLine, SharedString, Style, TextRun, UTF16Selection, Window, actions, div, fill, point,
    prelude::*, px, size,
};

use nexo_contracts::DocumentId;

use crate::editor::EditorModel;
use crate::emmet_popup_ui::{EmmetPopupState, render_emmet_popup_with_click};
use crate::explorer::WorkspaceBackend;
use crate::path_completion_ui::{
    ApplyPathOutcome, PathCompletionState, PathQueryIdentity, extract_relative_path_prefix,
    render_path_completion_popup,
};
use crate::syntax::{SyntaxDispatch, SyntaxSession, SyntaxTarget, resolve_line_color_runs};
use crate::theme::Theme;
use crate::web_editing::WebEditLanguage;

actions!(
    nexo_editor,
    [
        Backspace,
        Delete,
        Enter,
        InsertTab,
        Left,
        Right,
        Up,
        Down,
        Home,
        End,
        PageUp,
        PageDown,
        DocStart,
        DocEnd,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectHome,
        SelectEnd,
        SelectPageUp,
        SelectPageDown,
        SelectDocStart,
        SelectDocEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        ToggleComment,
        TriggerCompletion,
        DismissPathCompletion,
    ]
);

pub fn bind_editor_keys(cx: &mut App) {
    let ctx = Some("NexoEditor");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("enter", Enter, ctx),
        KeyBinding::new("tab", InsertTab, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("pageup", PageUp, ctx),
        KeyBinding::new("pagedown", PageDown, ctx),
        KeyBinding::new("ctrl-home", DocStart, ctx),
        KeyBinding::new("ctrl-end", DocEnd, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("shift-home", SelectHome, ctx),
        KeyBinding::new("shift-end", SelectEnd, ctx),
        KeyBinding::new("shift-pageup", SelectPageUp, ctx),
        KeyBinding::new("shift-pagedown", SelectPageDown, ctx),
        KeyBinding::new("ctrl-shift-home", SelectDocStart, ctx),
        KeyBinding::new("ctrl-shift-end", SelectDocEnd, ctx),
        KeyBinding::new("ctrl-a", SelectAll, ctx),
        KeyBinding::new("ctrl-c", Copy, ctx),
        KeyBinding::new("ctrl-x", Cut, ctx),
        KeyBinding::new("ctrl-v", Paste, ctx),
        KeyBinding::new("ctrl-z", Undo, ctx),
        KeyBinding::new("ctrl-shift-z", Redo, ctx),
        KeyBinding::new("ctrl-y", Redo, ctx),
        KeyBinding::new("ctrl-/", ToggleComment, ctx),
        KeyBinding::new("ctrl-space", TriggerCompletion, ctx),
        KeyBinding::new("escape", DismissPathCompletion, ctx),
    ]);
}

#[derive(Clone)]
struct ShapedVisibleLine {
    gutter: ShapedLine,
    content: ShapedLine,
}

#[derive(Clone)]
struct LayoutSnapshot {
    visible_start: usize,
    line_height: f32,
    bounds: Bounds<Pixels>,
    text_left: Pixels,
    lines: Vec<ShapedLine>,
}

pub struct EditorView {
    pub model: EditorModel,
    pub theme: Theme,
    pub focus_handle: FocusHandle,
    is_selecting: bool,
    last_snapshot: Option<LayoutSnapshot>,
    syntax: SyntaxSession,
    syntax_wait_epoch: u64,
    web_lang: WebEditLanguage,
    document_path: Option<PathBuf>,
    path_backend: Option<Arc<dyn WorkspaceBackend>>,
    workspace_epoch: u64,
    document_id: DocumentId,
    doc_generation: u64,
    pub path_completion: PathCompletionState,
    pub emmet_popup: EmmetPopupState,
}

impl EditorView {
    pub fn new(initial_text: &str, theme: Theme, focus_handle: FocusHandle) -> Self {
        Self {
            model: EditorModel::from_text(initial_text),
            theme,
            focus_handle,
            is_selecting: false,
            last_snapshot: None,
            syntax: SyntaxSession::default(),
            syntax_wait_epoch: 0,
            web_lang: WebEditLanguage::Plain,
            document_path: None,
            path_backend: None,
            workspace_epoch: 0,
            document_id: DocumentId(0),
            doc_generation: 0,
            path_completion: PathCompletionState::default(),
            emmet_popup: EmmetPopupState::default(),
        }
    }

    pub fn new_read_only(initial_text: &str, theme: Theme, focus_handle: FocusHandle) -> Self {
        Self {
            model: EditorModel::from_text_read_only(initial_text),
            theme,
            focus_handle,
            is_selecting: false,
            last_snapshot: None,
            syntax: SyntaxSession::default(),
            syntax_wait_epoch: 0,
            web_lang: WebEditLanguage::Plain,
            document_path: None,
            path_backend: None,
            workspace_epoch: 0,
            document_id: DocumentId(0),
            doc_generation: 0,
            path_completion: PathCompletionState::default(),
            emmet_popup: EmmetPopupState::default(),
        }
    }

    pub fn set_document_path(&mut self, path: Option<&Path>) {
        self.document_path = path.map(|p| p.to_path_buf());
        self.web_lang = WebEditLanguage::from_path(path);
    }

    pub fn set_path_context(
        &mut self,
        backend: Option<Arc<dyn WorkspaceBackend>>,
        workspace_epoch: u64,
        document_id: DocumentId,
        doc_generation: u64,
    ) {
        if self.workspace_epoch != workspace_epoch || self.document_id != document_id {
            self.path_completion.cancel_for_workspace_switch();
            self.emmet_popup.dismiss();
        }
        self.path_backend = backend;
        self.workspace_epoch = workspace_epoch;
        self.document_id = document_id;
        self.doc_generation = doc_generation;
    }

    pub fn path_identity(&self) -> PathQueryIdentity {
        PathQueryIdentity {
            workspace_epoch: self.workspace_epoch,
            document: self.document_id,
            generation: self.doc_generation,
            revision: self.model.revision(),
        }
    }

    pub fn dismiss_path_completion_if_open(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.path_completion.open && self.path_completion.pending.is_none() {
            return false;
        }
        self.path_completion.dismiss();
        cx.notify();
        true
    }

    pub fn dismiss_emmet_popup_if_open(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.emmet_popup.open {
            return false;
        }
        self.emmet_popup.dismiss();
        cx.notify();
        true
    }

    pub fn refresh_emmet_popup(&mut self) {
        if self.model.is_read_only() {
            self.emmet_popup.dismiss();
            return;
        }
        let text = self.model.text();
        let cursor = self.model.cursor_byte().min(text.len());
        if !text.is_char_boundary(cursor) {
            self.emmet_popup.dismiss();
            return;
        }
        let line_start = text[..cursor].rfind('\n').map_or(0, |i| i + 1);
        let line_before = &text[line_start..cursor];
        self.emmet_popup.refresh_from_line(
            line_before,
            self.web_lang,
            self.model.has_active_ime(),
            !self.model.selection_range().is_empty(),
            self.path_completion.open,
        );
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn set_syntax_target(&mut self, target: Option<SyntaxTarget>, cx: &mut Context<Self>) {
        if self.syntax.activate(target, &mut self.model) {
            self.syntax_wait_epoch = self.syntax_wait_epoch.saturating_add(1);
            cx.notify();
        }
    }

    pub fn deactivate_syntax(&mut self, cx: &mut Context<Self>) {
        if self.syntax.is_active() {
            self.syntax.deactivate(&mut self.model);
            self.syntax_wait_epoch = self.syntax_wait_epoch.saturating_add(1);
            cx.notify();
        }
    }

    pub fn active_syntax_workers(&self) -> usize {
        usize::from(self.syntax.is_active())
    }

    fn sync_syntax_for_viewport(&mut self, visible_bytes: Range<usize>, cx: &mut Context<Self>) {
        let Some(dispatch) = self
            .syntax
            .sync_and_request_viewport(&mut self.model, visible_bytes)
        else {
            return;
        };
        let epoch = self.syntax_wait_epoch;
        match dispatch {
            SyntaxDispatch::Viewport(vp) => {
                let task = cx.background_spawn(async move { vp.ticket.recv() });
                cx.spawn(async move |this, cx| {
                    let result = task.await.ok();
                    let _ = this.update(cx, |view, cx| {
                        if view.syntax_wait_epoch == epoch
                            && view.syntax.finish_viewport(
                                &mut view.model,
                                vp.version,
                                vp.viewport_seq,
                                vp.bytes,
                                result,
                            )
                        {
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            SyntaxDispatch::Wakeup(ticket) => {
                let task = cx.background_spawn(async move {
                    let _ = ticket.recv();
                });
                cx.spawn(async move |this, cx| {
                    task.await;
                    let _ = this.update(cx, |view, cx| {
                        if view.syntax_wait_epoch == epoch {
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
    }

    pub fn viewport_lines(&self) -> usize {
        self.last_snapshot
            .as_ref()
            .map(|s| ((f32::from(s.bounds.size.height) / s.line_height).floor() as usize).max(1))
            .unwrap_or(20)
    }

    fn after_cursor_move(&mut self, cx: &mut Context<Self>) {
        self.path_completion.dismiss();
        self.emmet_popup.dismiss();
        let rows = self.viewport_lines();
        self.model.ensure_cursor_visible(rows);
        cx.notify();
    }

    fn after_edit(&mut self, cx: &mut Context<Self>) {
        let rows = self.viewport_lines();
        self.model.ensure_cursor_visible(rows);
        self.maybe_query_path_completion(cx);
        self.refresh_emmet_popup();
        cx.notify();
    }

    pub fn maybe_query_path_completion(&mut self, cx: &mut Context<Self>) {
        if self.model.is_read_only() || self.model.has_active_ime() {
            self.path_completion.dismiss();
            return;
        }
        let (Some(backend), Some(doc_path)) =
            (self.path_backend.clone(), self.document_path.clone())
        else {
            self.path_completion.dismiss();
            return;
        };
        let text = self.model.text();
        let cursor = self.model.cursor_byte().min(text.len());
        if !text.is_char_boundary(cursor) {
            self.path_completion.dismiss();
            return;
        }
        let line_start = text[..cursor].rfind('\n').map_or(0, |i| i + 1);
        let line_before = &text[line_start..cursor];
        let Some(rel) = extract_relative_path_prefix(line_before, self.web_lang) else {
            self.path_completion.dismiss();
            return;
        };

        let doc_range = (line_start + rel.rel_range_in_line.start)..cursor;
        let identity = self.path_identity();
        let prefix = rel.prefix.clone();
        let context = rel.context;
        let serial = self
            .path_completion
            .begin_query(identity, doc_range, prefix.clone(), context);
        let task =
            cx.background_spawn(async move { backend.complete_path(&doc_path, &prefix, context) });
        cx.spawn(async move |this, cx| {
            let candidates = task.await;
            let _ = this.update(cx, |view, cx| {
                let live_id = view.path_identity();
                let ime = view.model.has_active_ime();
                match candidates {
                    Some(items) => {
                        view.path_completion
                            .accept_response(serial, live_id, ime, items);
                        if view.path_completion.open {
                            view.emmet_popup.dismiss();
                        } else {
                            view.refresh_emmet_popup();
                        }
                    }
                    None => {
                        if view
                            .path_completion
                            .pending
                            .as_ref()
                            .is_some_and(|p| p.serial == serial)
                        {
                            view.path_completion.dismiss();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn accept_selected_path_completion(&mut self, cx: &mut Context<Self>) -> bool {
        let identity = self.path_identity();
        match self
            .path_completion
            .apply_selected_to_model(&mut self.model, identity)
        {
            Ok(ApplyPathOutcome::Ignored) => false,
            Ok(ApplyPathOutcome::CompletedFile) => {
                let rows = self.viewport_lines();
                self.model.ensure_cursor_visible(rows);
                cx.notify();
                true
            }
            Ok(ApplyPathOutcome::ContinueDirectory) => {
                let rows = self.viewport_lines();
                self.model.ensure_cursor_visible(rows);
                self.maybe_query_path_completion(cx);
                cx.notify();
                true
            }
            Err(_) => {
                cx.notify();
                true
            }
        }
    }

    /// Selects a verified UTF-8 byte range (checking `expected_revision` if given) and scrolls
    /// the cursor into view.
    pub fn select_utf8_range(
        &mut self,
        expected_revision: Option<nexo_contracts::Revision>,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Result<(), nexo_contracts::ServiceError> {
        self.model.select_utf8_range(expected_revision, range)?;
        let rows = self.viewport_lines();
        self.model.ensure_cursor_visible(rows);
        cx.notify();
        Ok(())
    }

    /// Applies one or more verified non-overlapping UTF-8 byte replacements as a single atomic
    /// edit transaction and scrolls the resulting cursor into view.
    pub fn replace_ranges_bytes(
        &mut self,
        expected_revision: Option<nexo_contracts::Revision>,
        replacements: Vec<(Range<usize>, String)>,
        cx: &mut Context<Self>,
    ) -> Result<usize, nexo_contracts::ServiceError> {
        let count = self
            .model
            .replace_ranges_bytes(expected_revision, replacements)?;
        if count > 0 {
            self.emmet_popup.dismiss();
            self.path_completion.dismiss();
            let rows = self.viewport_lines();
            self.model.ensure_cursor_visible(rows);
            cx.notify();
        }
        Ok(count)
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        if !self.model.is_read_only() && self.model.backspace_smart().is_ok() {
            self.after_edit(cx);
        }
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        if !self.model.is_read_only() && self.model.delete().is_ok() {
            self.after_edit(cx);
        }
    }

    fn enter(&mut self, _: &Enter, _: &mut Window, cx: &mut Context<Self>) {
        if !self.model.has_active_ime() {
            if self.path_completion.open && self.accept_selected_path_completion(cx) {
                return;
            }
            if self.accept_selected_emmet_popup(cx) {
                return;
            }
        }
        if !self.model.is_read_only() && self.model.insert_newline_smart(self.web_lang).is_ok() {
            self.after_edit(cx);
        }
    }

    pub fn accept_emmet_at(&mut self, idx: usize, cx: &mut Context<Self>) -> bool {
        if self.model.is_read_only()
            || self.model.has_active_ime()
            || self.path_completion.open
            || !self.emmet_popup.open
            || idx >= self.emmet_popup.suggestions.len()
        {
            return false;
        }
        self.emmet_popup.selected_idx = idx;
        self.accept_selected_emmet_popup(cx)
    }

    pub fn accept_selected_emmet_popup(&mut self, cx: &mut Context<Self>) -> bool {
        if self.model.is_read_only()
            || self.model.has_active_ime()
            || self.path_completion.open
            || !self.emmet_popup.open
        {
            return false;
        }
        let Some(selected) = self.emmet_popup.selected().cloned() else {
            return false;
        };
        if self
            .model
            .expand_emmet_selected(self.web_lang, &selected.abbreviation)
            .unwrap_or(false)
        {
            self.emmet_popup.dismiss();
            self.after_edit(cx);
            return true;
        }
        false
    }

    pub fn trigger_completion(
        &mut self,
        _: &TriggerCompletion,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_read_only()
            || self.model.has_active_ime()
            || !self.model.selection_range().is_empty()
        {
            return;
        }
        let text = self.model.text();
        let cursor = self.model.cursor_byte().min(text.len());
        if text.is_char_boundary(cursor) {
            let line_start = text[..cursor].rfind('\n').map_or(0, |i| i + 1);
            let line_before = &text[line_start..cursor];
            if extract_relative_path_prefix(line_before, self.web_lang).is_some()
                && self.path_backend.is_some()
            {
                self.emmet_popup.dismiss();
                self.maybe_query_path_completion(cx);
                cx.notify();
                return;
            }
        }
        self.refresh_emmet_popup();
        cx.notify();
    }

    pub fn cursor_popup_origin(&self) -> (f32, f32) {
        let Some(snap) = self.last_snapshot.as_ref() else {
            return (56.0, 28.0);
        };
        let pos = self.model.cursor_position();
        if pos.line < snap.visible_start {
            return (56.0, 28.0);
        }
        let rel_row = pos.line - snap.visible_start;
        let Some(shaped) = snap.lines.get(rel_row) else {
            return (56.0, 28.0);
        };
        let span = self.model.line_span(pos.line);
        let in_line = self
            .model
            .cursor_byte()
            .saturating_sub(span.content.start)
            .min(span.content.len());
        let cursor_x = f32::from(snap.text_left - snap.bounds.left()) - self.model.scroll_x
            + f32::from(shaped.x_for_index(in_line));
        let max_x = (f32::from(snap.bounds.size.width) - 416.0).max(16.0);
        let x = cursor_x.clamp(16.0, max_x);

        let popup_h = 220.0f32;
        let below_y = (rel_row + 1) as f32 * snap.line_height + 4.0;
        let max_h = f32::from(snap.bounds.size.height);
        let y = if below_y + popup_h > max_h && rel_row as f32 * snap.line_height > popup_h {
            (rel_row as f32 * snap.line_height - popup_h - 4.0).max(4.0)
        } else {
            below_y.clamp(4.0, (max_h - 60.0).max(4.0))
        };
        (x, y)
    }

    fn toggle_comment(&mut self, _: &ToggleComment, _: &mut Window, cx: &mut Context<Self>) {
        if !self.model.is_read_only() && self.model.toggle_comment(self.web_lang).unwrap_or(false) {
            self.after_edit(cx);
        }
    }

    fn insert_tab(&mut self, _: &InsertTab, _: &mut Window, cx: &mut Context<Self>) {
        if !self.model.has_active_ime()
            && self.path_completion.open
            && self.accept_selected_path_completion(cx)
        {
            return;
        }
        if !self.model.is_read_only()
            && !self.model.has_active_ime()
            && self.emmet_popup.open
            && let Some(selected) = self.emmet_popup.selected().cloned()
            && selected.abbreviation != self.emmet_popup.query
            && self
                .model
                .expand_emmet_selected(self.web_lang, &selected.abbreviation)
                .unwrap_or(false)
        {
            self.emmet_popup.dismiss();
            self.after_edit(cx);
            return;
        }
        if !self.model.is_read_only() && self.model.insert_tab_smart(self.web_lang).is_ok() {
            self.after_edit(cx);
        }
    }

    fn dismiss_path_completion(
        &mut self,
        _: &DismissPathCompletion,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dismiss_path_completion_if_open(cx) && !self.dismiss_emmet_popup_if_open(cx) {
            cx.propagate();
        }
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_left(false);
        self.after_cursor_move(cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_right(false);
        self.after_cursor_move(cx);
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if self.path_completion.open {
            self.path_completion.move_selection(-1);
            cx.notify();
            return;
        }
        if self.emmet_popup.open {
            self.emmet_popup.move_selection(-1);
            cx.notify();
            return;
        }
        self.model.move_up(false);
        self.after_cursor_move(cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if self.path_completion.open {
            self.path_completion.move_selection(1);
            cx.notify();
            return;
        }
        if self.emmet_popup.open {
            self.emmet_popup.move_selection(1);
            cx.notify();
            return;
        }
        self.model.move_down(false);
        self.after_cursor_move(cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_home(false);
        self.after_cursor_move(cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_end(false);
        self.after_cursor_move(cx);
    }

    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.viewport_lines();
        self.model.page_up(rows, false);
        self.after_cursor_move(cx);
    }

    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.viewport_lines();
        self.model.page_down(rows, false);
        self.after_cursor_move(cx);
    }

    fn doc_start(&mut self, _: &DocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_doc_start(false);
        self.after_cursor_move(cx);
    }

    fn doc_end(&mut self, _: &DocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_doc_end(false);
        self.after_cursor_move(cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_left(true);
        self.after_cursor_move(cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_right(true);
        self.after_cursor_move(cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_up(true);
        self.after_cursor_move(cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_down(true);
        self.after_cursor_move(cx);
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_home(true);
        self.after_cursor_move(cx);
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_end(true);
        self.after_cursor_move(cx);
    }

    fn select_page_up(&mut self, _: &SelectPageUp, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.viewport_lines();
        self.model.page_up(rows, true);
        self.after_cursor_move(cx);
    }

    fn select_page_down(&mut self, _: &SelectPageDown, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.viewport_lines();
        self.model.page_down(rows, true);
        self.after_cursor_move(cx);
    }

    fn select_doc_start(&mut self, _: &SelectDocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_doc_start(true);
        self.after_cursor_move(cx);
    }

    fn select_doc_end(&mut self, _: &SelectDocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.model.move_doc_end(true);
        self.after_cursor_move(cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.model.select_all();
        cx.notify();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(selected) = self.model.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected.to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if self.model.is_read_only() {
            return;
        }
        if let Some(selected) = self.model.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected.to_string()));
            if self.model.insert_text("").is_ok() {
                self.after_edit(cx);
            }
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if self.model.is_read_only() {
            return;
        }
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
            && self.model.insert_text(&text).is_ok()
        {
            self.after_edit(cx);
        }
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if !self.model.is_read_only() && self.model.undo().unwrap_or(false) {
            self.after_edit(cx);
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if !self.model.is_read_only() && self.model.redo().unwrap_or(false) {
            self.after_edit(cx);
        }
    }

    fn byte_for_point(&self, pt: Point<Pixels>) -> usize {
        let Some(snap) = self.last_snapshot.as_ref() else {
            return self.model.cursor_byte();
        };
        if snap.lines.is_empty() {
            return 0;
        }
        let rel_y = (f32::from(pt.y - snap.bounds.top())).max(0.0);
        let row_in_view = (rel_y / snap.line_height).floor() as usize;
        let clamped_row = row_in_view.min(snap.lines.len() - 1);
        let line_idx = (snap.visible_start + clamped_row).min(self.model.line_count() - 1);
        let line_start = self.model.line_span(line_idx).content.start;
        let rel_x = (pt.x - snap.text_left + px(self.model.scroll_x)).max(px(0.0));
        let rel_byte = snap.lines[clamped_row].closest_index_for_x(rel_x);
        line_start + rel_byte
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle);
        self.is_selecting = true;
        let byte = self.byte_for_point(ev.position);
        self.model.set_cursor_byte(byte, ev.modifiers.shift);
        cx.notify();
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            let byte = self.byte_for_point(ev.position);
            self.model.set_cursor_byte(byte, true);
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_scroll_wheel(&mut self, ev: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line_h = self
            .last_snapshot
            .as_ref()
            .map(|s| s.line_height)
            .unwrap_or(20.0);
        let delta = ev.delta.pixel_delta(px(line_h));
        let dy = f32::from(delta.y);
        let dx = f32::from(delta.x);
        if dy.abs() > 0.01 {
            let step = (-dy / line_h).round() as isize;
            let step = if step == 0 {
                if dy < 0.0 { 1 } else { -1 }
            } else {
                step
            };
            self.model.scroll_by_lines(step);
        }
        if dx.abs() > 0.01 {
            self.model.scroll_x_by(-dx);
        }
        cx.notify();
    }
}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (actual, text) = self.model.text_for_utf16_range(range_utf16);
        actual_range.replace(actual);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let range = self.model.range_to_utf16(&self.model.selection_range());
        Some(UTF16Selection {
            range,
            reversed: self.model.selection_reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        if self.model.is_read_only() {
            return None;
        }
        self.model
            .marked_range()
            .map(|r| self.model.range_to_utf16(&r))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.model.unmark_text();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_read_only() {
            return;
        }
        let applied = if range_utf16.is_none()
            && self.model.marked_range().is_none()
            && new_text.chars().count() == 1
        {
            self.model.insert_typed_char_smart(new_text, self.web_lang)
        } else {
            self.model.replace_text_utf16(range_utf16, new_text)
        };
        if applied.is_ok() {
            log::info!(
                target: "nexo_editor",
                "edit rev={} dirty={} lines={} len={}",
                self.model.revision().0,
                self.model.is_dirty(),
                self.model.line_count(),
                self.model.len_bytes()
            );
            self.after_edit(cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_read_only() {
            return;
        }
        if self
            .model
            .replace_and_mark_text_utf16(range_utf16, new_text, new_selected_range_utf16)
            .is_ok()
        {
            self.after_edit(cx);
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let snap = self.last_snapshot.as_ref()?;
        let byte_range = self.model.range_from_utf16(&range_utf16);
        let start_pos = self.model.cursor_position();
        let line_idx = start_pos.line;
        if line_idx < snap.visible_start {
            return None;
        }
        let rel_row = line_idx - snap.visible_start;
        let shaped = snap.lines.get(rel_row)?;
        let span = self.model.line_span(line_idx);
        let start_in_line = byte_range
            .start
            .saturating_sub(span.content.start)
            .min(span.content.len());
        let end_in_line = byte_range
            .end
            .saturating_sub(span.content.start)
            .min(span.content.len());
        let top = bounds.top() + px(rel_row as f32 * snap.line_height);
        let bottom = top + px(snap.line_height);
        Some(Bounds::from_corners(
            point(
                snap.text_left - px(self.model.scroll_x) + shaped.x_for_index(start_in_line),
                top,
            ),
            point(
                snap.text_left - px(self.model.scroll_x) + shaped.x_for_index(end_in_line),
                bottom,
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        pt: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let byte = self.byte_for_point(pt);
        Some(self.model.utf16_offset_from_utf8(byte))
    }
}

struct EditorCanvas {
    editor: Entity<EditorView>,
}

struct EditorPrepaint {
    visible_start: usize,
    line_height: f32,
    text_left: Pixels,
    lines: Vec<ShapedVisibleLine>,
    quads: Vec<PaintQuad>,
}

impl IntoElement for EditorCanvas {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for EditorCanvas {
    type RequestLayoutState = ();
    type PrepaintState = EditorPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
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
        (window.request_layout(style, [], cx), ())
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
        let line_height = 20.0_f32;
        let font_size = px(14.0);
        let (visible, visible_bytes) = {
            let view = self.editor.read(cx);
            let visible = view
                .model
                .visible_line_range(f32::from(bounds.size.height), line_height);
            let bytes = if visible.start < visible.end {
                let start = view.model.line_span(visible.start).content.start;
                let end = view.model.line_span(visible.end - 1).full_end;
                start..end
            } else {
                0..0
            };
            (visible, bytes)
        };
        self.editor.update(cx, |view, cx| {
            view.sync_syntax_for_viewport(visible_bytes, cx);
        });

        let view = self.editor.read(cx);
        let t = &view.theme.tokens;
        let total_lines = view.model.line_count();
        let digits = total_lines.max(1).ilog10() as usize + 1;
        let gutter_width = ((digits.max(2) as f32) * 9.0 + 28.0).max(52.0);
        let text_left = bounds.left() + px(gutter_width + 12.0);
        let current_rev = view.model.revision().0;

        let selection = view.model.selection_range();
        let marked = view.model.marked_range();
        let cursor_pos = view.model.cursor_position();
        let focused = view.focus_handle.is_focused(window);
        let mut font = window.text_style().font();
        font.family = SharedString::from("Consolas");

        let mut shaped_lines = Vec::with_capacity(visible.len());
        let mut quads = Vec::new();

        // Gutter background & divider
        quads.push(fill(
            Bounds::new(bounds.origin, size(px(gutter_width), bounds.size.height)),
            t.bg_surface.to_gpui(),
        ));
        quads.push(fill(
            Bounds::new(
                point(bounds.left() + px(gutter_width), bounds.top()),
                size(px(1.0), bounds.size.height),
            ),
            t.border_subtle.to_gpui(),
        ));

        for (row, line_idx) in visible.clone().enumerate() {
            let y = bounds.top() + px(row as f32 * line_height);
            let span = view.model.line_span(line_idx);
            let line_text = view.model.line_str(line_idx);

            if line_idx == cursor_pos.line {
                quads.push(fill(
                    Bounds::new(
                        point(bounds.left() + px(gutter_width + 1.0), y),
                        size(
                            (bounds.size.width - px(gutter_width + 1.0)).max(px(0.0)),
                            px(line_height),
                        ),
                    ),
                    t.bg_subtle.to_gpui(),
                ));
            }

            let num_label = SharedString::from(format!("{:>width$}", line_idx + 1, width = digits));
            let gutter_run = TextRun {
                len: num_label.len(),
                font: font.clone(),
                color: if line_idx == cursor_pos.line {
                    t.fg_primary.to_gpui().into()
                } else {
                    t.fg_muted.to_gpui().into()
                },
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let gutter_shaped =
                window
                    .text_system()
                    .shape_line(num_label, px(12.0), &[gutter_run], None);

            let display = SharedString::from(line_text.to_string());
            let line_captures = if marked.is_some() && view.model.has_provisional_composition() {
                &[][..]
            } else {
                view.syntax.captures_for_line(current_rev, &span.content)
            };
            let content_runs = resolve_line_color_runs(
                span.content.clone(),
                line_captures,
                marked.as_ref(),
                font.clone(),
                t,
            );
            let content_shaped =
                window
                    .text_system()
                    .shape_line(display, font_size, &content_runs, None);

            // Multi-line selection highlight on this visible row
            if !selection.is_empty()
                && selection.start < span.full_end.max(span.content.end + 1)
                && selection.end > span.content.start
            {
                let sel_start = selection
                    .start
                    .saturating_sub(span.content.start)
                    .min(line_text.len());
                let sel_end = selection
                    .end
                    .saturating_sub(span.content.start)
                    .min(line_text.len());
                let x0 =
                    text_left - px(view.model.scroll_x) + content_shaped.x_for_index(sel_start);
                let mut x1 =
                    text_left - px(view.model.scroll_x) + content_shaped.x_for_index(sel_end);
                if selection.end > span.content.end {
                    x1 += px(8.0);
                }
                if x1 > x0 {
                    quads.push(fill(
                        Bounds::from_corners(point(x0, y), point(x1, y + px(line_height))),
                        t.bg_selection.to_gpui(),
                    ));
                }
            }

            if focused && line_idx == cursor_pos.line {
                let caret_x = text_left - px(view.model.scroll_x)
                    + content_shaped.x_for_index(cursor_pos.byte_column.min(line_text.len()));
                quads.push(fill(
                    Bounds::new(
                        point(caret_x, y + px(1.0)),
                        size(px(2.0), px(line_height - 2.0)),
                    ),
                    t.accent_primary.to_gpui(),
                ));
            }

            shaped_lines.push(ShapedVisibleLine {
                gutter: gutter_shaped,
                content: content_shaped,
            });
        }

        // Scrollbar track & thumb on right edge
        if total_lines > visible.len() {
            let track_x = bounds.right() - px(8.0);
            let h = f32::from(bounds.size.height).max(1.0);
            let thumb_h =
                ((visible.len() as f32 / total_lines as f32) * h).clamp(24.0_f32.min(h), h);
            let max_top = total_lines.saturating_sub(1).max(1) as f32;
            let thumb_y =
                bounds.top() + px((view.model.scroll_top_line as f32 / max_top) * (h - thumb_h));
            quads.push(fill(
                Bounds::new(point(track_x, thumb_y), size(px(6.0), px(thumb_h))),
                t.border_strong.to_gpui(),
            ));
        }

        EditorPrepaint {
            visible_start: visible.start,
            line_height,
            text_left,
            lines: shaped_lines,
            quads,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.editor.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );

        for quad in prepaint.quads.drain(..) {
            window.paint_quad(quad);
        }

        let scroll_x = px(self.editor.read(cx).model.scroll_x);
        let mut shaped_contents = Vec::with_capacity(prepaint.lines.len());
        for (row, line) in prepaint.lines.iter().enumerate() {
            let y = bounds.top() + px(row as f32 * prepaint.line_height);
            let gutter_origin = point(bounds.left() + px(12.0), y);
            let _ = line
                .gutter
                .paint(gutter_origin, px(prepaint.line_height), window, cx);
            let text_origin = point(prepaint.text_left - scroll_x, y);
            let _ = line
                .content
                .paint(text_origin, px(prepaint.line_height), window, cx);
            shaped_contents.push(line.content.clone());
        }

        self.editor.update(cx, |view, _| {
            view.last_snapshot = Some(LayoutSnapshot {
                visible_start: prepaint.visible_start,
                line_height: prepaint.line_height,
                bounds,
                text_left: prepaint.text_left,
                lines: shaped_contents,
            });
        });
    }
}

impl Render for EditorView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("nexo-editor-view")
            .key_context("NexoEditor")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::insert_tab))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::doc_start))
            .on_action(cx.listener(Self::doc_end))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::select_page_up))
            .on_action(cx.listener(Self::select_page_down))
            .on_action(cx.listener(Self::select_doc_start))
            .on_action(cx.listener(Self::select_doc_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::toggle_comment))
            .on_action(cx.listener(Self::trigger_completion))
            .on_action(cx.listener(Self::dismiss_path_completion))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(self.theme.tokens.bg_canvas.to_gpui())
            .child(EditorCanvas {
                editor: cx.entity(),
            })
            .children({
                let (px_x, px_y) = self.cursor_popup_origin();
                render_path_completion_popup(&self.path_completion, &self.theme)
                    .or_else(|| {
                        render_emmet_popup_with_click(
                            &self.emmet_popup,
                            &self.theme,
                            Some(|idx| {
                                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.accept_emmet_at(idx, cx);
                                })
                            }),
                        )
                    })
                    .map(|popup| div().absolute().left(px(px_x)).top(px(px_y)).child(popup))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        App, Application, Entity, EntityInputHandler, Keystroke, Modifiers, Window, WindowBounds,
        WindowOptions, px, size,
    };
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    fn run_in_gpui_editor_window(
        test_fn: impl FnOnce(&mut Entity<EditorView>, &mut Window, &mut App) + 'static,
    ) {
        let panic_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let panic_capture = panic_slot.clone();
        let test_fn = Mutex::new(Some(test_fn));

        Application::new().run(move |cx| {
            bind_editor_keys(cx);
            let bounds = gpui::Bounds::centered(None, size(px(800.0), px(500.0)), cx);
            let editor_slot: Arc<Mutex<Option<Entity<EditorView>>>> = Arc::new(Mutex::new(None));
            let editor_capture = editor_slot.clone();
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
                        let ed = cx.new(|_cx| {
                            EditorView::new("", Theme::builtin(crate::theme::ThemeId::Obsidian), fh)
                        });
                        *editor_capture.lock().unwrap() = Some(ed.clone());
                        ed
                    },
                )
                .expect("open offscreen test window");

            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut editor = editor_slot.lock().unwrap().take().unwrap();
                cx.update_window(window.into(), |_, window, cx| {
                    let fh = editor.read(cx).focus_handle.clone();
                    window.focus(&fh);
                    // First draw registers ElementInputHandler for EditorView on the window.
                    let _ = window.draw(cx);
                    if let Some(f) = test_fn.lock().unwrap().take() {
                        f(&mut editor, window, cx);
                    }
                })
                .unwrap();
            }));
            if let Err(err) = res {
                let msg = err
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| err.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_else(|| "panic inside gpui window test".to_owned());
                *panic_capture.lock().unwrap() = Some(msg);
            }
            cx.quit();
        });

        if let Some(msg) = panic_slot.lock().unwrap().take() {
            panic!("{msg}");
        }
    }

    fn type_chars_via_gpui(
        editor: &Entity<EditorView>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        for ch in text.chars() {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            editor.update(cx, |view, cx| {
                view.replace_text_in_range(None, s, window, cx);
            });
        }
    }

    #[test]
    fn gpui_keyboard_matrix_us_es_la_and_es_es() {
        run_in_gpui_editor_window(|editor, window, cx| {
            // Row 1: Pairs (), {}, [], "" in empty HTML, prefixed HTML, and TypeScript + Ctrl+Z + lexical guards.
            for (path, initial, cursor_at) in [
                ("empty.html", "", 0usize),
                (
                    "prefix.html",
                    "<main>hola</main>\n",
                    "<main>hola</main>\n".len(),
                ),
                ("main.ts", "const x = 1;\n", "const x = 1;\n".len()),
            ] {
                editor.update(cx, |view, _| {
                    view.set_document_path(Some(Path::new(path)));
                });
                for (open, pair) in [("(", "()"), ("{", "{}"), ("[", "[]"), ("\"", "\"\"")] {
                    editor.update(cx, |view, _| {
                        view.model = EditorModel::from_text(initial);
                        view.model.set_cursor_byte(cursor_at, false);
                    });
                    type_chars_via_gpui(editor, open, window, cx);
                    assert_eq!(
                        editor.read(cx).model.text(),
                        format!("{initial}{pair}"),
                        "{path} pair {pair}"
                    );
                    assert_eq!(editor.read(cx).model.cursor_byte(), cursor_at + 1);
                    assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-z").unwrap(), cx));
                    assert_eq!(editor.read(cx).model.text(), initial);
                }
            }
            // Single quote in HTML prose and '(' before alphanumeric stay literal.
            editor.update(cx, |view, _| {
                view.set_document_path(Some(Path::new("empty.html")));
                view.model = EditorModel::from_text("don");
                view.model.set_cursor_byte(3, false);
            });
            type_chars_via_gpui(editor, "'t ", window, cx);
            assert_eq!(editor.read(cx).model.text(), "don't ");
            editor.update(cx, |view, _| {
                view.model = EditorModel::from_text("foo");
                view.model.set_cursor_byte(0, false);
            });
            type_chars_via_gpui(editor, "(", window, cx);
            assert_eq!(editor.read(cx).model.text(), "(foo");

            // Row 2: Tags div, span, section, button, app-card in empty HTML & app.html, Enter, tab switch, no duplicate close.
            for path in ["empty.html", "src/app/app.html"] {
                editor.update(cx, |view, _| {
                    view.set_document_path(Some(Path::new(path)));
                });
                for tag in ["div", "span", "section", "button", "app-card"] {
                    editor.update(cx, |view, _| {
                        view.model = EditorModel::from_text("");
                    });
                    type_chars_via_gpui(editor, &format!("<{tag}>"), window, cx);
                    assert_eq!(editor.read(cx).model.text(), format!("<{tag}></{tag}>"));
                    assert_eq!(
                        editor.read(cx).model.cursor_byte(),
                        format!("<{tag}>").len()
                    );
                }
            }
            // Enter between <div>|</div> expands with 4-space indent.
            editor.update(cx, |view, _| {
                view.model = EditorModel::from_text("");
            });
            type_chars_via_gpui(editor, "<div>", window, cx);
            assert!(window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx));
            assert_eq!(editor.read(cx).model.text(), "<div>\n    \n</div>");
            assert_eq!(editor.read(cx).model.cursor_byte(), "<div>\n    ".len());

            // Tab switch to prefix.html and non-duplication when closing tag already exists.
            editor.update(cx, |view, _| {
                view.set_document_path(Some(Path::new("prefix.html")));
                view.model = EditorModel::from_text("<main>hola</main>\n<div</div>");
                view.model
                    .set_cursor_byte("<main>hola</main>\n<div".len(), false);
            });
            type_chars_via_gpui(editor, ">", window, cx);
            assert_eq!(
                editor.read(cx).model.text(),
                "<main>hola</main>\n<div></div>"
            );

            // Row 3: Normal & AltGr delimiter keys across en-US, es-LA, and es-ES.
            for (layout, keystroke, expected) in [
                (
                    "en-US {",
                    Keystroke {
                        modifiers: Modifiers {
                            shift: true,
                            ..Default::default()
                        },
                        key: "{".into(),
                        key_char: Some("{".into()),
                    },
                    "{}",
                ),
                (
                    "es-LA {",
                    Keystroke {
                        modifiers: Modifiers::default(),
                        key: "{".into(),
                        key_char: Some("{".into()),
                    },
                    "{}",
                ),
                (
                    "es-ES AltGr+{",
                    Keystroke {
                        modifiers: Modifiers::default(),
                        key: "{".into(),
                        key_char: Some("{".into()),
                    },
                    "{}",
                ),
                (
                    "es-ES AltGr+[",
                    Keystroke {
                        modifiers: Modifiers::default(),
                        key: "[".into(),
                        key_char: Some("[".into()),
                    },
                    "[]",
                ),
                (
                    "es-LA AltGr+Q (@ with Ctrl+Alt)",
                    Keystroke {
                        modifiers: Modifiers {
                            control: true,
                            alt: true,
                            ..Default::default()
                        },
                        key: "q".into(),
                        key_char: Some("@".into()),
                    },
                    "@",
                ),
                (
                    "es-LA AltGr+' (\\ with Ctrl+Alt)",
                    Keystroke {
                        modifiers: Modifiers {
                            control: true,
                            alt: true,
                            ..Default::default()
                        },
                        key: "'".into(),
                        key_char: Some("\\".into()),
                    },
                    "\\",
                ),
                (
                    "es-ES AltGr+2 (@)",
                    Keystroke {
                        modifiers: Modifiers::default(),
                        key: "@".into(),
                        key_char: Some("@".into()),
                    },
                    "@",
                ),
            ] {
                editor.update(cx, |view, _| {
                    view.set_document_path(Some(Path::new("main.ts")));
                    view.model = EditorModel::from_text("");
                });
                let handled = window.dispatch_keystroke(keystroke, cx);
                assert!(handled, "keystroke for {layout} must be handled");
                assert_eq!(editor.read(cx).model.text(), expected, "layout {layout}");
                assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-z").unwrap(), cx));
                assert_eq!(editor.read(cx).model.text(), "", "undo after {layout}");
            }

            // Row 4: Dead keys ('´' + 'a' -> 'á', '´' + space -> '´', '´' + '"' inside attribute) + single-step Ctrl+Z.
            editor.update(cx, |view, cx| {
                view.set_document_path(Some(Path::new("empty.html")));
                view.model = EditorModel::from_text("");
                view.replace_and_mark_text_in_range(None, "´", None, window, cx);
                assert!(view.marked_text_range(window, cx).is_some());
                view.replace_text_in_range(None, "á", window, cx);
                assert!(view.marked_text_range(window, cx).is_none());
                assert_eq!(view.model.text(), "á");
            });
            assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-z").unwrap(), cx));
            assert_eq!(
                editor.read(cx).model.text(),
                "",
                "Ctrl+Z after dead-key composition must undo 'á' in one action"
            );

            // Dead key + space inserts literal '´' once and undoes in one action.
            editor.update(cx, |view, cx| {
                view.replace_and_mark_text_in_range(None, "´", None, window, cx);
                view.replace_text_in_range(None, "´", window, cx);
                assert!(view.marked_text_range(window, cx).is_none());
                assert_eq!(view.model.text(), "´");
            });
            assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-z").unwrap(), cx));
            assert_eq!(editor.read(cx).model.text(), "");

            // Dead key + '"' inside an HTML attribute (<div title="">) preserves quotes & cursor.
            editor.update(cx, |view, cx| {
                view.model = EditorModel::from_text("<div title=\"\"></div>");
                view.model.set_cursor_byte("<div title=\"".len(), false);
                view.replace_and_mark_text_in_range(None, "´", None, window, cx);
                view.replace_text_in_range(None, "´", window, cx);
                view.replace_text_in_range(None, "\"", window, cx);
                assert_eq!(view.model.text(), "<div title=\"´\"></div>");
                assert_eq!(view.model.cursor_byte(), "<div title=\"´\"".len());
            });

            // Row 5: Ctrl+/ across US and Spanish (Ctrl+Shift+7 -> key="/") in TS and HTML + literal '/'.
            editor.update(cx, |view, _| {
                view.set_document_path(Some(Path::new("main.ts")));
                view.model = EditorModel::from_text("const a = 1;\nconst b = 2;");
                view.model.set_cursor_byte(0, false);
                view.model
                    .set_cursor_byte("const a = 1;\nconst b = 2;".len(), true);
            });
            assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-/").unwrap(), cx));
            assert_eq!(
                editor.read(cx).model.text(),
                "// const a = 1;\n// const b = 2;"
            );
            assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-/").unwrap(), cx));
            assert_eq!(editor.read(cx).model.text(), "const a = 1;\nconst b = 2;");

            editor.update(cx, |view, _| {
                view.set_document_path(Some(Path::new("empty.html")));
                view.model = EditorModel::from_text("<div>hola</div>");
                view.model.set_cursor_byte(3, false);
            });
            assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-/").unwrap(), cx));
            assert_eq!(editor.read(cx).model.text(), "<!-- <div>hola</div> -->");
            assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-/").unwrap(), cx));
            assert_eq!(editor.read(cx).model.text(), "<div>hola</div>");

            editor.update(cx, |view, _| {
                view.model = EditorModel::from_text("");
            });
            type_chars_via_gpui(editor, "/", window, cx);
            assert_eq!(editor.read(cx).model.text(), "/");

            // Row 6: Paste literal '(' and '<div></div>' over selection without auto-close.
            editor.update(cx, |view, cx| {
                view.set_document_path(Some(Path::new("empty.html")));
                view.model = EditorModel::from_text("ab");
                view.model.set_cursor_byte(0, false);
                view.model.set_cursor_byte(2, true);
                cx.write_to_clipboard(ClipboardItem::new_string("(".to_owned()));
            });
            if cx.read_from_clipboard().is_some() {
                assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-v").unwrap(), cx));
                assert_eq!(editor.read(cx).model.text(), "(");
            }
            editor.update(cx, |view, cx| {
                view.model = EditorModel::from_text("ab");
                view.replace_text_in_range(Some(0..2), "(", window, cx);
                assert_eq!(view.model.text(), "(");
                view.model = EditorModel::from_text("ab");
                view.replace_text_in_range(Some(0..2), "<div></div>", window, cx);
                assert_eq!(view.model.text(), "<div></div>");
            });

            // Row 7: IME composition with emoji UTF-16 offsets, multi-char commit, cancel, and single-step Ctrl+Z.
            editor.update(cx, |view, cx| {
                view.model = EditorModel::from_text("a🚀b");
                view.model.set_cursor_byte("a🚀".len(), false);
                view.replace_and_mark_text_in_range(None, "漢", None, window, cx);
                assert_eq!(view.marked_text_range(window, cx), Some(3..4));
                assert_eq!(view.model.text(), "a🚀漢b");
                view.replace_and_mark_text_in_range(None, "漢字", None, window, cx);
                assert_eq!(view.marked_text_range(window, cx), Some(3..5));
                view.replace_text_in_range(None, "漢字", window, cx);
                assert!(view.marked_text_range(window, cx).is_none());
                assert_eq!(view.model.text(), "a🚀漢字b");
            });
            assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-z").unwrap(), cx));
            assert_eq!(editor.read(cx).model.text(), "a🚀b");

            // Cancelling an IME composition restores pre-composition buffer cleanly.
            editor.update(cx, |view, cx| {
                view.model.set_cursor_byte("a🚀".len(), false);
                view.replace_and_mark_text_in_range(None, "漢", None, window, cx);
                assert_eq!(view.model.text(), "a🚀漢b");
                view.replace_and_mark_text_in_range(None, "", None, window, cx);
                assert!(view.marked_text_range(window, cx).is_none());
                assert_eq!(view.model.text(), "a🚀b");
            });

            // Row 8: Emmet Tab expansion across HTML, Angular, TSX, SCSS, atomic Ctrl+Z undo & IME guard.
            editor.update(cx, |view, _| {
                view.set_document_path(Some(Path::new("src/app/app.component.html")));
                view.model = EditorModel::from_text("    ul>li*2");
                view.model.set_cursor_byte("    ul>li*2".len(), false);
            });
            assert!(window.dispatch_keystroke(Keystroke::parse("tab").unwrap(), cx));
            assert_eq!(
                editor.read(cx).model.text(),
                "    <ul>\n        <li></li>\n        <li></li>\n    </ul>"
            );
            assert_eq!(
                editor.read(cx).model.cursor_byte(),
                "    <ul>\n        <li>".len()
            );
            assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-z").unwrap(), cx));
            assert_eq!(editor.read(cx).model.text(), "    ul>li*2");

            editor.update(cx, |view, _| {
                view.model = EditorModel::from_text("ngif");
                view.model.set_cursor_byte(4, false);
            });
            assert!(window.dispatch_keystroke(Keystroke::parse("tab").unwrap(), cx));
            assert_eq!(editor.read(cx).model.text(), "@if (condition) {\n    \n}");

            editor.update(cx, |view, _| {
                view.set_document_path(Some(Path::new("card.tsx")));
                view.model = EditorModel::from_text("div.card");
                view.model.set_cursor_byte("div.card".len(), false);
            });
            assert!(window.dispatch_keystroke(Keystroke::parse("tab").unwrap(), cx));
            assert_eq!(
                editor.read(cx).model.text(),
                "<div className=\"card\"></div>"
            );

            editor.update(cx, |view, _| {
                view.set_document_path(Some(Path::new("styles.scss")));
                view.model = EditorModel::from_text("df");
                view.model.set_cursor_byte(2, false);
            });
            assert!(window.dispatch_keystroke(Keystroke::parse("tab").unwrap(), cx));
            assert_eq!(editor.read(cx).model.text(), "display: flex;");

            editor.update(cx, |view, cx| {
                view.set_document_path(Some(Path::new("index.html")));
                view.model = EditorModel::from_text("");
                view.replace_and_mark_text_in_range(None, "div", None, window, cx);
            });
            assert!(window.dispatch_keystroke(Keystroke::parse("tab").unwrap(), cx));
            assert_eq!(editor.read(cx).model.text(), "div    ");
        });
    }

    #[test]
    fn gpui_emmet_popup_wires_editor_keyboard_navigation_selection_and_guards() {
        run_in_gpui_editor_window(|editor, window, cx| {
            // 1. Angular typing opens Emmet popup near cursor with expanded preview; Down selects ngfor, Tab expands atomically + Ctrl+Z undoes.
            editor.update(cx, |view, cx| {
                view.set_document_path(Some(Path::new("app.component.html")));
                view.model = EditorModel::from_text("");
                view.replace_text_in_range(None, "ng", window, cx);
            });
            let _ = window.draw(cx);
            let (pop_x, pop_y) = editor.read(cx).cursor_popup_origin();
            assert!(pop_x >= 16.0 && pop_y >= 4.0);
            assert!(editor.read(cx).emmet_popup.open);
            let rev_before_nav = editor.read(cx).model.revision();
            assert!(
                editor
                    .read(cx)
                    .emmet_popup
                    .selected()
                    .is_some_and(|s| s.expanded_preview.contains('<'))
            );
            assert!(window.dispatch_keystroke(Keystroke::parse("down").unwrap(), cx));
            assert!(window.dispatch_keystroke(Keystroke::parse("down").unwrap(), cx));
            assert_eq!(editor.read(cx).model.text(), "ng");
            assert_eq!(editor.read(cx).model.revision(), rev_before_nav);
            assert_eq!(
                editor
                    .read(cx)
                    .emmet_popup
                    .selected()
                    .map(|s| s.abbreviation.as_str()),
                Some("ngfor")
            );
            assert!(window.dispatch_keystroke(Keystroke::parse("tab").unwrap(), cx));
            assert!(editor.read(cx).model.text().starts_with("@for ("));
            assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-z").unwrap(), cx));
            assert_eq!(editor.read(cx).model.text(), "ng");

            // 2. Escape closes Emmet popup cleanly, and Ctrl+Space reopens it.
            assert!(editor.read(cx).emmet_popup.open);
            assert!(window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx));
            assert!(!editor.read(cx).emmet_popup.open);
            assert!(window.dispatch_keystroke(Keystroke::parse("ctrl-space").unwrap(), cx));
            assert!(editor.read(cx).emmet_popup.open);

            // 3. Enter accepts selected suggestion and Unicode + tab stops work safely.
            editor.update(cx, |view, _cx| {
                view.set_document_path(Some(Path::new("index.html")));
                view.model = EditorModel::from_text("<span>☕</span> ul>li{🚀}+div");
                view.model
                    .set_cursor_byte("<span>☕</span> ul>li{🚀}+div".len(), false);
                view.refresh_emmet_popup();
            });
            assert!(editor.read(cx).emmet_popup.open);
            assert!(window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx));
            let expanded = editor.read(cx).model.text().to_string();
            assert!(expanded.starts_with("<span>☕</span> <ul>"));
            assert!(expanded.contains("<li>🚀</li>"));
            assert!(expanded.contains("<div></div>"));
            let stop1 = editor.read(cx).model.cursor_byte();
            assert!(window.dispatch_keystroke(Keystroke::parse("tab").unwrap(), cx));
            let stop2 = editor.read(cx).model.cursor_byte();
            assert!(stop2 > stop1);

            // 4. Click acceptance & Formatter replacement dismisses popup and clears stops.
            editor.update(cx, |view, cx| {
                view.set_document_path(Some(Path::new("app.component.html")));
                view.model = EditorModel::from_text("ng");
                view.model.set_cursor_byte(2, false);
                view.refresh_emmet_popup();
                assert!(view.accept_emmet_at(1, cx));
            });
            assert!(editor.read(cx).model.text().starts_with("@if ("));
            editor.update(cx, |view, cx| {
                view.refresh_emmet_popup();
                let rev = view.model.revision();
                let len = view.model.len_bytes();
                let _ =
                    view.replace_ranges_bytes(Some(rev), vec![(0..len, "<div></div>".into())], cx);
                assert!(!view.emmet_popup.open);
            });

            // 5. Active IME composition suppresses popup.
            editor.update(cx, |view, cx| {
                view.model = EditorModel::from_text("");
                view.replace_and_mark_text_in_range(None, "div", None, window, cx);
            });
            assert!(!editor.read(cx).emmet_popup.open);
        });
    }
}
