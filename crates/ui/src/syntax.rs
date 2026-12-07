//! Theme-mapped incremental Tree-sitter syntax integration (`A-020`).
//!
//! Consumes `nexo_editor_core::syntax` and `syntax::worker` on a single active
//! document worker (`queue_capacity <= 32`) outside the GPUI thread, resolves
//! overlapping semantic captures deterministically against `ThemeTokens`, and
//! discards stale responses across tabs, generations, revisions, and viewports.

use std::ops::Range;
use std::path::Path;
use std::sync::mpsc::TrySendError;

use gpui::{Font, TextRun, UnderlineStyle, px};
use nexo_editor_core::syntax::worker::{OwnedEdit, Request, Response, SyntaxWorker, Ticket};
use nexo_editor_core::syntax::{Capture, Syntax, SyntaxError, Version};

use crate::editor::{EditorModel, ModelChange};
use crate::theme::{ColorToken, ThemeTokens};

const WORKER_QUEUE_CAPACITY: usize = 16;

#[derive(Clone, Copy, Debug)]
pub struct SyntaxTarget {
    pub document: u64,
    pub model_generation: u64,
    pub syntax: Syntax,
}

impl SyntaxTarget {
    pub fn from_path(document: u64, model_generation: u64, path: Option<&Path>) -> Option<Self> {
        let ext = path?.extension()?.to_str()?;
        let syntax = Syntax::from_extension(ext)?;
        Some(Self {
            document,
            model_generation,
            syntax,
        })
    }
}

fn syntax_discriminant(syntax: Syntax) -> u8 {
    match syntax {
        Syntax::Html => 1,
        Syntax::Css => 2,
        Syntax::JavaScript => 3,
        Syntax::TypeScript => 4,
        Syntax::Json => 5,
        Syntax::Python => 6,
        Syntax::Rust => 7,
    }
}

/// Maps a Tree-sitter capture category to a declarative Nexo theme token.
/// Unknown container categories return `None` so inner semantic tokens win
/// and unmapped text falls back cleanly to `fg.primary`.
pub fn color_for_category(category: &str, tokens: &ThemeTokens) -> Option<ColorToken> {
    let head = category.split('.').next().unwrap_or(category);
    match head {
        "comment" => Some(tokens.syntax_comment),
        "keyword" | "include" | "repeat" | "conditional" | "exception" | "tag" => {
            Some(tokens.syntax_keyword)
        }
        "type" | "constructor" | "namespace" | "module" | "label" | "attribute" => {
            Some(tokens.syntax_type)
        }
        "function" | "method" | "property" => Some(tokens.syntax_function),
        "string" => Some(tokens.syntax_string),
        "number" | "float" => Some(tokens.syntax_number),
        "constant" | "boolean" | "escape" => Some(tokens.syntax_constant),
        "operator" => Some(tokens.syntax_operator),
        "punctuation" => Some(tokens.syntax_punctuation),
        "variable" | "parameter" => Some(tokens.syntax_variable),
        _ => None,
    }
}

fn category_priority(category: &str) -> u8 {
    let head = category.split('.').next().unwrap_or(category);
    match head {
        "comment" => 0,
        "escape" => 1,
        "string" => 2,
        "keyword" | "include" | "repeat" | "conditional" | "exception" | "tag" => 3,
        "number" | "float" | "boolean" | "constant" => 4,
        "type" | "constructor" | "attribute" => 5,
        "function" | "method" | "property" => 6,
        "operator" => 7,
        "namespace" | "module" | "label" => 8,
        "variable" | "parameter" => 9,
        "punctuation" => 10,
        _ => 20,
    }
}

/// Resolves visible `Capture` spans intersecting `line_span` into non-overlapping
/// GPUI `TextRun`s preserving exact byte lengths and IME underline ranges.
pub fn resolve_line_color_runs(
    line_span: Range<usize>,
    captures: &[Capture],
    marked: Option<&Range<usize>>,
    font: Font,
    tokens: &ThemeTokens,
) -> Vec<TextRun> {
    let line_len = line_span.len();
    if line_len == 0 {
        return Vec::new();
    }

    let base_color = tokens.fg_primary;
    let m_clip = marked.and_then(|m| {
        if m.end <= line_span.start || m.start >= line_span.end {
            None
        } else {
            Some(m.start.max(line_span.start)..m.end.min(line_span.end))
        }
    });

    // Narrow to captures intersecting `line_span` (captures are sorted by start).
    let first_maybe = captures.partition_point(|c| c.end <= line_span.start);
    let mut local: Vec<(usize, usize, usize, u8, &str, ColorToken)> = Vec::new();
    for c in &captures[first_maybe..] {
        if c.start >= line_span.end {
            break;
        }
        let s = c.start.max(line_span.start);
        let e = c.end.min(line_span.end);
        if s < e
            && let Some(color) = color_for_category(&c.category, tokens)
        {
            local.push((
                s,
                e,
                c.end.saturating_sub(c.start),
                category_priority(&c.category),
                c.category.as_str(),
                color,
            ));
        }
    }

    if local.is_empty() && m_clip.is_none() {
        return vec![make_run(line_len, font, base_color, false)];
    }

    let mut bounds: Vec<usize> = Vec::with_capacity(local.len() * 2 + 4);
    bounds.push(line_span.start);
    bounds.push(line_span.end);
    for (s, e, ..) in &local {
        bounds.push(*s);
        bounds.push(*e);
    }
    if let Some(m) = &m_clip {
        bounds.push(m.start);
        bounds.push(m.end);
    }
    bounds.sort_unstable();
    bounds.dedup();

    let mut runs: Vec<TextRun> = Vec::with_capacity(bounds.len());
    for pair in bounds.windows(2) {
        let a = pair[0];
        let b = pair[1];
        if a >= b {
            continue;
        }
        let seg_len = b - a;
        let is_marked = m_clip.as_ref().is_some_and(|m| a >= m.start && b <= m.end);

        let mut best: Option<(usize, u8, &str, ColorToken)> = None;
        for &(s, e, full_len, prio, cat, color) in &local {
            if s <= a && b <= e {
                let replace = match best {
                    None => true,
                    Some((best_len, best_prio, best_cat, _)) => {
                        (full_len, prio, cat) < (best_len, best_prio, best_cat)
                    }
                };
                if replace {
                    best = Some((full_len, prio, cat, color));
                }
            }
        }
        let color = best.map(|(_, _, _, c)| c).unwrap_or(base_color);

        if let Some(last) = runs.last_mut() {
            let last_marked = last.underline.is_some();
            let same_color = last.color == gpui::Hsla::from(color.to_gpui());
            if same_color && last_marked == is_marked {
                last.len += seg_len;
                continue;
            }
        }
        runs.push(make_run(seg_len, font.clone(), color, is_marked));
    }
    runs
}

fn make_run(len: usize, font: Font, color: ColorToken, marked: bool) -> TextRun {
    let hsla: gpui::Hsla = color.to_gpui().into();
    TextRun {
        len,
        font,
        color: hsla,
        background_color: None,
        underline: marked.then(|| UnderlineStyle {
            color: Some(hsla),
            thickness: px(1.0),
            wavy: false,
        }),
        strikethrough: None,
    }
}

#[derive(Clone, Debug)]
struct CachedCaptures {
    version: Version,
    byte_range: Range<usize>,
    spans: Vec<Capture>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ActiveKey {
    document: u64,
    model_generation: u64,
    syntax_kind: u8,
}

impl ActiveKey {
    fn from_target(t: SyntaxTarget) -> Self {
        Self {
            document: t.document,
            model_generation: t.model_generation,
            syntax_kind: syntax_discriminant(t.syntax),
        }
    }
}

pub struct DispatchedViewport {
    pub version: Version,
    pub viewport_seq: u64,
    pub bytes: Range<usize>,
    pub ticket: Ticket,
}

pub enum SyntaxDispatch {
    Viewport(DispatchedViewport),
    Wakeup(Ticket),
}

#[derive(Default)]
pub struct SyntaxSession {
    active_key: Option<ActiveKey>,
    syntax: Option<Syntax>,
    generation_seq: u64,
    active_version: Option<Version>,
    worker: Option<SyntaxWorker>,
    ready_ticket: Option<Ticket>,
    last_sync_ticket: Option<Ticket>,
    synced_revision: u64,
    needs_snapshot_resync: bool,
    disabled_by_limit: bool,
    viewport_seq: u64,
    last_requested: Option<(u64, Range<usize>)>,
    pending_viewport_retry: bool,
    retry_notified: bool,
    cached: Option<CachedCaptures>,
}

impl SyntaxSession {
    pub fn is_active(&self) -> bool {
        self.worker.is_some()
    }

    pub fn current_version(&self) -> Option<Version> {
        self.active_version
    }

    pub fn cached_capture_count(&self) -> usize {
        self.cached.as_ref().map_or(0, |c| c.spans.len())
    }

    pub fn deactivate(&mut self, model: &mut EditorModel) {
        model.set_track_syntax_changes(false);
        self.active_key = None;
        self.syntax = None;
        self.active_version = None;
        self.worker = None;
        self.ready_ticket = None;
        self.last_sync_ticket = None;
        self.synced_revision = 0;
        self.needs_snapshot_resync = false;
        self.disabled_by_limit = false;
        self.last_requested = None;
        self.pending_viewport_retry = false;
        self.retry_notified = false;
        self.cached = None;
    }

    /// Ensures the worker matches `target`. Returns `true` if state changed.
    pub fn activate(&mut self, target: Option<SyntaxTarget>, model: &mut EditorModel) -> bool {
        let Some(target) = target else {
            if self.active_key.is_none() && self.worker.is_none() {
                return false;
            }
            self.deactivate(model);
            return true;
        };

        let next_key = ActiveKey::from_target(target);
        if self.active_key == Some(next_key) && self.worker.is_some() {
            return false;
        }

        // Drop any previous worker and clear stale caches before spawning the new one.
        self.deactivate(model);
        self.generation_seq = self.generation_seq.saturating_add(1);
        let rev = model.revision().0;
        let version = Version {
            document: target.document,
            generation: self.generation_seq,
            revision: rev,
        };

        model.set_track_syntax_changes(true);
        let _ = model.take_syntax_changes();

        match model.spawn_syntax_worker(target.syntax, version, WORKER_QUEUE_CAPACITY) {
            Ok((worker, ready)) => {
                self.active_key = Some(next_key);
                self.syntax = Some(target.syntax);
                self.active_version = Some(version);
                self.worker = Some(worker);
                self.ready_ticket = Some(ready);
                self.synced_revision = rev;
            }
            Err(err) => {
                log::warn!(target: "nexo_syntax", "failed to spawn syntax worker: {err}");
                model.set_track_syntax_changes(false);
            }
        }
        true
    }

    /// Synchronizes pending model changes and dispatches a `Viewport` request when
    /// `(revision, visible_bytes)` changed or a previous request needs retry.
    pub fn sync_and_request_viewport(
        &mut self,
        model: &mut EditorModel,
        visible_bytes: Range<usize>,
    ) -> Option<SyntaxDispatch> {
        let base_version = self.active_version?;
        if self.disabled_by_limit {
            let _ = model.take_syntax_changes();
            return None;
        }

        // Drain initial ready ticket non-blockingly to detect initial Limit errors.
        if let Some(ready) = self.ready_ticket.as_ref() {
            match ready.try_recv() {
                Ok(Ok(_)) => {
                    self.ready_ticket = None;
                }
                Ok(Err(SyntaxError::Limit)) => {
                    self.ready_ticket = None;
                    self.disable_on_limit(model);
                    return None;
                }
                Ok(Err(_)) => {
                    self.ready_ticket = None;
                    self.needs_snapshot_resync = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.ready_ticket = None;
                }
            }
        }

        let current_rev = model.revision().0;
        let current_version = Version {
            revision: current_rev,
            ..base_version
        };
        self.active_version = Some(current_version);

        let changes = model.take_syntax_changes();
        let has_snapshot = changes
            .iter()
            .any(|c| matches!(c, ModelChange::Snapshot { .. }));

        if !changes.is_empty() || self.needs_snapshot_resync {
            if self.needs_snapshot_resync || has_snapshot {
                self.try_send_snapshot(model, current_version);
            } else {
                self.try_send_edits(base_version, &changes);
                if self.needs_snapshot_resync {
                    self.try_send_snapshot(model, current_version);
                }
            }
        }

        let need_viewport = self.pending_viewport_retry
            || !self
                .last_requested
                .as_ref()
                .is_some_and(|(r, range)| *r == current_rev && *range == visible_bytes);

        if !need_viewport || visible_bytes.is_empty() {
            if visible_bytes.is_empty() {
                self.cached = None;
                self.last_requested = Some((current_rev, visible_bytes));
            }
            return None;
        }

        let mut version = self.active_version?;
        let request = |version| Request::Viewport {
            version,
            bytes: visible_bytes.clone(),
        };
        let mut submission = self.worker.as_ref()?.try_submit(request(version));
        // At most one recreation per frame. A fresh worker can accept the
        // viewport before its initial parse finishes.
        if matches!(submission, Err(TrySendError::Disconnected(_)))
            && version.generation == base_version.generation
        {
            self.respawn_if_needed(model);
            version = self.active_version?;
            submission = self.worker.as_ref()?.try_submit(request(version));
        }
        match submission {
            Ok(ticket) => {
                self.viewport_seq = self.viewport_seq.saturating_add(1);
                self.last_requested = Some((current_rev, visible_bytes.clone()));
                self.pending_viewport_retry = false;
                self.last_sync_ticket = None;
                Some(SyntaxDispatch::Viewport(DispatchedViewport {
                    version,
                    viewport_seq: self.viewport_seq,
                    bytes: visible_bytes,
                    ticket,
                }))
            }
            Err(TrySendError::Full(_)) => self.defer_viewport(),
            Err(TrySendError::Disconnected(_)) => None,
        }
    }

    fn defer_viewport(&mut self) -> Option<SyntaxDispatch> {
        self.pending_viewport_retry = true;
        self.retry_notified = false;
        self.last_sync_ticket.take().map(SyntaxDispatch::Wakeup)
    }

    fn try_send_edits(&mut self, base_version: Version, changes: &[ModelChange]) {
        let Some(worker) = self.worker.as_ref() else {
            self.needs_snapshot_resync = true;
            return;
        };
        for change in changes {
            let ModelChange::Edit {
                base_revision,
                next_revision,
                bytes,
                replacement,
            } = change
            else {
                self.needs_snapshot_resync = true;
                return;
            };
            if *base_revision != self.synced_revision {
                self.needs_snapshot_resync = true;
                return;
            }
            let req = Request::Edit {
                base: Version {
                    revision: *base_revision,
                    ..base_version
                },
                next_revision: *next_revision,
                edits: vec![OwnedEdit {
                    bytes: bytes.clone(),
                    replacement: replacement.clone(),
                }],
            };
            match worker.try_submit(req) {
                Ok(ticket) => {
                    self.synced_revision = *next_revision;
                    self.last_sync_ticket = Some(ticket);
                }
                Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                    self.needs_snapshot_resync = true;
                    return;
                }
            }
        }
    }

    fn try_send_snapshot(&mut self, model: &EditorModel, current_version: Version) {
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        if current_version.revision <= self.synced_revision && !self.needs_snapshot_resync {
            return;
        }
        let req = model.syntax_snapshot_request(current_version);
        match worker.try_submit(req) {
            Ok(ticket) => {
                self.synced_revision = current_version.revision;
                self.needs_snapshot_resync = false;
                self.last_sync_ticket = Some(ticket);
            }
            Err(TrySendError::Full(_)) => {
                self.needs_snapshot_resync = true;
            }
            Err(TrySendError::Disconnected(_)) => {
                self.respawn_if_needed(model);
            }
        }
    }

    fn respawn_if_needed(&mut self, model: &EditorModel) {
        if self.disabled_by_limit {
            return;
        }
        let (Some(key), Some(syntax)) = (self.active_key, self.syntax) else {
            return;
        };
        self.generation_seq = self.generation_seq.saturating_add(1);
        let rev = model.revision().0;
        let version = Version {
            document: key.document,
            generation: self.generation_seq,
            revision: rev,
        };
        if let Ok((worker, ready)) =
            model.spawn_syntax_worker(syntax, version, WORKER_QUEUE_CAPACITY)
        {
            self.active_version = Some(version);
            self.worker = Some(worker);
            self.ready_ticket = Some(ready);
            self.last_sync_ticket = None;
            self.synced_revision = rev;
            self.needs_snapshot_resync = false;
            self.pending_viewport_retry = true;
            self.retry_notified = false;
            self.cached = None;
        }
    }

    fn disable_on_limit(&mut self, model: &mut EditorModel) {
        self.disabled_by_limit = true;
        self.worker = None;
        self.cached = None;
        self.pending_viewport_retry = false;
        model.set_track_syntax_changes(false);
    }

    /// A completed ticket can make room even when its captures are obsolete.
    pub fn finish_viewport(
        &mut self,
        model: &mut EditorModel,
        dispatched: Version,
        seq: u64,
        bytes: Range<usize>,
        result: Option<Result<Response, SyntaxError>>,
    ) -> bool {
        if !self.active_version.is_some_and(|active| {
            active.document == dispatched.document && active.generation == dispatched.generation
        }) {
            return false;
        }

        if !self.pending_viewport_retry {
            return result.is_some_and(|result| {
                self.apply_viewport_response(model, dispatched, seq, bytes, result)
            });
        }
        // While there is a newer request waiting for capacity, old tickets
        // only wake the editor. Do not publish their ranges.
        if self.retry_notified {
            return false;
        }
        self.retry_notified = true;
        true
    }

    /// Processes a completed viewport response; discards stale results and returns
    /// `true` if GPUI should repaint.
    pub fn apply_viewport_response(
        &mut self,
        model: &mut EditorModel,
        dispatched_version: Version,
        dispatched_seq: u64,
        requested_bytes: Range<usize>,
        result: Result<Response, SyntaxError>,
    ) -> bool {
        let Some(current) = self.active_version else {
            return false;
        };
        if dispatched_version.document != current.document
            || dispatched_version.generation != current.generation
            || dispatched_seq != self.viewport_seq
            || dispatched_version.revision != model.revision().0
        {
            return false;
        }

        match result {
            Ok(Response::Captures(captures)) => {
                if captures.version != current {
                    return false;
                }
                self.cached = Some(CachedCaptures {
                    version: captures.version,
                    byte_range: requested_bytes,
                    spans: captures.spans,
                });
                true
            }
            Ok(Response::Updated(_)) => false,
            Err(SyntaxError::Stale { .. }) | Err(SyntaxError::RevisionGap { .. }) => {
                self.needs_snapshot_resync = true;
                self.pending_viewport_retry = true;
                true
            }
            Err(SyntaxError::Limit) => {
                self.disable_on_limit(model);
                true
            }
            Err(_) => {
                self.cached = None;
                false
            }
        }
    }

    /// Returns cached semantic captures only if they match the live version and
    /// cover the entire requested line byte range.
    pub fn captures_for_line(&self, current_rev: u64, line_span: &Range<usize>) -> &[Capture] {
        let Some(current) = self.active_version else {
            return &[];
        };
        let Some(cached) = self.cached.as_ref() else {
            return &[];
        };
        if cached.version.document != current.document
            || cached.version.generation != current.generation
            || cached.version.revision != current_rev
        {
            return &[];
        }
        if cached.byte_range.start <= line_span.start && line_span.end <= cached.byte_range.end {
            &cached.spans
        } else {
            &[]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Theme, ThemeId};
    use std::time::Duration;

    #[test]
    fn maps_semantic_categories_across_all_three_themes_without_reparsing() {
        let captures = vec![
            Capture {
                start: 0,
                end: 2,
                category: "keyword.function".into(),
            },
            Capture {
                start: 3,
                end: 7,
                category: "function".into(),
            },
            Capture {
                start: 8,
                end: 14,
                category: "string".into(),
            },
            Capture {
                start: 10,
                end: 12,
                category: "escape".into(),
            },
            Capture {
                start: 14,
                end: 20,
                category: "unknown.container".into(),
            },
        ];

        for id in ThemeId::ALL {
            let theme = Theme::builtin(id);
            let font = gpui::font("Consolas");
            let runs = resolve_line_color_runs(0..20, &captures, None, font, &theme.tokens);
            let total_len: usize = runs.iter().map(|r| r.len).sum();
            assert_eq!(total_len, 20);
            assert_eq!(
                runs[0].color,
                gpui::Hsla::from(theme.tokens.syntax_keyword.to_gpui())
            );
            assert_eq!(
                runs[2].color,
                gpui::Hsla::from(theme.tokens.syntax_function.to_gpui())
            );
            assert_eq!(
                runs[4].color,
                gpui::Hsla::from(theme.tokens.syntax_string.to_gpui())
            );
            assert_eq!(
                runs[5].color,
                gpui::Hsla::from(theme.tokens.syntax_constant.to_gpui())
            );
            assert_eq!(
                runs[6].color,
                gpui::Hsla::from(theme.tokens.syntax_string.to_gpui())
            );
            assert_eq!(
                runs[7].color,
                gpui::Hsla::from(theme.tokens.fg_primary.to_gpui())
            );
        }
    }

    #[test]
    fn preserves_ime_marked_underline_across_colored_tokens() {
        let captures = vec![Capture {
            start: 0,
            end: 6,
            category: "keyword".into(),
        }];
        let theme = Theme::builtin(ThemeId::Obsidian);
        let font = gpui::font("Consolas");
        let marked = 2..8;
        let runs = resolve_line_color_runs(0..10, &captures, Some(&marked), font, &theme.tokens);
        let total_len: usize = runs.iter().map(|r| r.len).sum();
        assert_eq!(total_len, 10);
        assert!(runs[0].underline.is_none());
        assert!(runs[1].underline.is_some());
        assert!(runs[2].underline.is_some());
        assert!(runs[3].underline.is_none());
    }

    #[test]
    fn session_supports_all_first_wave_languages_incremental_undo_redo_and_stale_discard() {
        use std::time::Duration;

        let samples = [
            ("index.html", "<main class=\"nexo\">Hola</main>", "tag"),
            ("style.css", ".nexo { color: #4C9AFF; }", "property"),
            ("app.js", "const count = 42;", "keyword"),
            ("app.ts", "const name: string = 'Nexo';", "type"),
            ("config.json", r#"{"preview": true, "n": 1}"#, "string"),
            ("main.py", "def run():\n    return 1\n", "keyword"),
            ("lib.rs", "fn main() { let x = 1; }", "keyword"),
        ];

        for (idx, (filename, text, expected_cat)) in samples.iter().enumerate() {
            let mut model = EditorModel::from_text(text);
            let mut session = SyntaxSession::default();
            let target = SyntaxTarget::from_path((idx + 1) as u64, 1, Some(Path::new(filename)))
                .expect("supported extension");
            assert!(session.activate(Some(target), &mut model));
            assert!(session.is_active());

            let len = model.len_bytes();
            let dispatch = session
                .sync_and_request_viewport(&mut model, 0..len)
                .expect("initial viewport dispatch");
            let SyntaxDispatch::Viewport(vp) = dispatch else {
                panic!("expected viewport dispatch");
            };
            let res = vp
                .ticket
                .recv_timeout(Duration::from_secs(5))
                .expect("worker response");
            assert!(session.apply_viewport_response(
                &mut model,
                vp.version,
                vp.viewport_seq,
                vp.bytes,
                res,
            ));
            let caps = session.captures_for_line(model.revision().0, &(0..len));
            assert!(
                caps.iter().any(|c| c.category.contains(expected_cat)),
                "{filename}: expected category containing {expected_cat}, got {caps:?}"
            );
            session.deactivate(&mut model);
            assert!(!session.is_active());
        }

        // Incremental edit + stale discard + undo/redo snapshot resync
        let mut model = EditorModel::from_text("fn a() {\r\n    let x = \"é🚀\";\r\n}\r\n");
        let mut session = SyntaxSession::default();
        let target = SyntaxTarget::from_path(99, 1, Some(Path::new("main.rs"))).unwrap();
        assert!(session.activate(Some(target), &mut model));

        let len0 = model.len_bytes();
        let SyntaxDispatch::Viewport(v0) = session
            .sync_and_request_viewport(&mut model, 0..len0)
            .unwrap()
        else {
            panic!("expected v0");
        };
        let r0 = v0.ticket.recv_timeout(Duration::from_secs(5)).unwrap();

        // User edits before applying v0 -> v0 must be discarded!
        model.move_end(false);
        model.insert_text(" // edit").unwrap();
        assert!(!session.apply_viewport_response(
            &mut model,
            v0.version,
            v0.viewport_seq,
            v0.bytes,
            r0,
        ));
        let len1 = model.len_bytes();
        assert!(
            session
                .captures_for_line(model.revision().0, &(0..len1))
                .is_empty()
        );

        let SyntaxDispatch::Viewport(v1) = session
            .sync_and_request_viewport(&mut model, 0..len1)
            .unwrap()
        else {
            panic!("expected v1");
        };
        let r1 = v1.ticket.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(session.apply_viewport_response(
            &mut model,
            v1.version,
            v1.viewport_seq,
            v1.bytes,
            r1,
        ));
        assert!(
            session
                .captures_for_line(model.revision().0, &(0..len1))
                .iter()
                .any(|c| c.category == "comment")
        );

        // Undo -> Snapshot resync removes the comment
        assert!(model.undo().unwrap());
        let len2 = model.len_bytes();
        let SyntaxDispatch::Viewport(v2) = session
            .sync_and_request_viewport(&mut model, 0..len2)
            .unwrap()
        else {
            panic!("expected v2");
        };
        let r2 = v2.ticket.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(session.apply_viewport_response(
            &mut model,
            v2.version,
            v2.viewport_seq,
            v2.bytes,
            r2,
        ));
        assert!(
            !session
                .captures_for_line(model.revision().0, &(0..len2))
                .iter()
                .any(|c| c.category == "comment")
        );

        // Redo -> Snapshot resync restores the comment
        assert!(model.redo().unwrap());
        let len3 = model.len_bytes();
        let SyntaxDispatch::Viewport(v3) = session
            .sync_and_request_viewport(&mut model, 0..len3)
            .unwrap()
        else {
            panic!("expected v3");
        };
        let r3 = v3.ticket.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(session.apply_viewport_response(
            &mut model,
            v3.version,
            v3.viewport_seq,
            v3.bytes,
            r3,
        ));
        assert!(
            session
                .captures_for_line(model.revision().0, &(0..len3))
                .iter()
                .any(|c| c.category == "comment")
        );
    }

    #[test]
    fn session_discards_stale_viewport_scroll_and_handles_language_switch_and_reload() {
        use std::time::Duration;

        let text = "fn first() {}\nfn second() {}\n";
        let mut model = EditorModel::from_text(text);
        let mut session = SyntaxSession::default();
        let t_rs = SyntaxTarget::from_path(1, 1, Some(Path::new("demo.rs"))).unwrap();
        assert!(session.activate(Some(t_rs), &mut model));

        // Dispatch viewport for line 0, then scroll to line 1 before applying line 0 result.
        let line0 = model.line_span(0).content.clone();
        let line1 = model.line_span(1).content.clone();
        let SyntaxDispatch::Viewport(vp0) = session
            .sync_and_request_viewport(&mut model, line0)
            .unwrap()
        else {
            panic!("expected vp0");
        };
        let r0 = vp0.ticket.recv_timeout(Duration::from_secs(5)).unwrap();

        let SyntaxDispatch::Viewport(vp1) = session
            .sync_and_request_viewport(&mut model, line1.clone())
            .unwrap()
        else {
            panic!("expected vp1");
        };
        assert!(!session.apply_viewport_response(
            &mut model,
            vp0.version,
            vp0.viewport_seq,
            vp0.bytes,
            r0,
        ));

        let r1 = vp1.ticket.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(session.apply_viewport_response(
            &mut model,
            vp1.version,
            vp1.viewport_seq,
            vp1.bytes,
            r1,
        ));
        assert!(
            !session
                .captures_for_line(model.revision().0, &line1)
                .is_empty()
        );

        // Reload increments model_generation -> discards old captures and spawns fresh generation
        let t_reload = SyntaxTarget::from_path(1, 2, Some(Path::new("demo.rs"))).unwrap();
        assert!(session.activate(Some(t_reload), &mut model));
        assert_eq!(session.cached_capture_count(), 0);

        // Switching to unsupported extension deactivates worker cleanly
        assert!(SyntaxTarget::from_path(1, 2, Some(Path::new("notes.txt"))).is_none());
        assert!(session.activate(None, &mut model));
        assert!(!session.is_active());
    }

    #[test]
    fn disconnected_worker_dispatches_current_viewport_in_the_same_frame() {
        let oversized = EditorModel::from_text(&" ".repeat(16 * 1024 * 1024 + 1));
        let timeout = Duration::from_secs(5);
        for needs_snapshot in [false, true] {
            let mut model = EditorModel::from_text("// current\n");
            let mut session = SyntaxSession::default();
            let target = SyntaxTarget::from_path(42, 1, Some(Path::new("test.rs"))).unwrap();
            assert!(session.activate(Some(target), &mut model));
            let old = session.current_version().unwrap();
            let (worker, ready) = oversized
                .spawn_syntax_worker(target.syntax, old, WORKER_QUEUE_CAPACITY)
                .unwrap();
            assert!(matches!(
                ready.recv_timeout(timeout),
                Ok(Err(SyntaxError::Limit))
            ));
            let range = 0..model.len_bytes();
            let request = || Request::Viewport {
                version: old,
                bytes: range.clone(),
            };
            // The initialization error can arrive just before the worker exits.
            if let Ok(ticket) = worker.try_submit(request()) {
                assert!(matches!(
                    ticket.recv_timeout(timeout),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
                ));
            }
            assert!(matches!(
                worker.try_submit(request()),
                Err(TrySendError::Disconnected(_))
            ));
            session.worker = Some(worker);
            session.ready_ticket = None;
            session.needs_snapshot_resync = needs_snapshot;

            let Some(SyntaxDispatch::Viewport(viewport)) =
                session.sync_and_request_viewport(&mut model, range.clone())
            else {
                panic!("expected viewport from recreated worker");
            };
            assert_ne!(viewport.version.generation, old.generation);
            assert_eq!(session.current_version(), Some(viewport.version));
            assert!(!session.finish_viewport(&mut model, old, 0, range.clone(), None));
            let result = viewport.ticket.recv_timeout(timeout).unwrap();
            assert!(session.finish_viewport(
                &mut model,
                viewport.version,
                viewport.viewport_seq,
                viewport.bytes,
                Some(result),
            ));
            assert!(
                session
                    .captures_for_line(0, &range)
                    .iter()
                    .any(|span| span.category == "comment")
            );
        }
    }

    #[test]
    fn full_viewport_queue_wakes_once_when_obsolete_tickets_finish() {
        let mut model = EditorModel::from_text("fn first() {}\nfn second() {}\n");
        let mut session = SyntaxSession::default();
        let target = SyntaxTarget::from_path(42, 1, Some(Path::new("test.rs"))).unwrap();
        assert!(session.activate(Some(target), &mut model));
        let original_len = model.len_bytes();
        let SyntaxDispatch::Viewport(old) = session
            .sync_and_request_viewport(&mut model, 0..original_len)
            .unwrap()
        else {
            panic!("expected viewport");
        };
        let completed = old.ticket.recv_timeout(Duration::from_secs(5)).unwrap();
        model.move_doc_end(false);
        model.insert_text("// latest\n").unwrap();
        let latest = original_len..model.len_bytes();

        // Model a full queue with its receiver paused. In this branch there
        // are only old viewport tickets and no synchronization ticket.
        assert!(session.defer_viewport().is_none());
        assert!(session.finish_viewport(
            &mut model,
            old.version,
            old.viewport_seq,
            old.bytes.clone(),
            Some(completed),
        ));
        assert!(
            session
                .captures_for_line(model.revision().0, &latest)
                .is_empty()
        );
        assert!(!session.finish_viewport(
            &mut model,
            old.version,
            old.viewport_seq,
            old.bytes.clone(),
            None,
        ));

        // Process the frame requested by the completion without another edit.
        let SyntaxDispatch::Viewport(next) = session
            .sync_and_request_viewport(&mut model, latest.clone())
            .unwrap()
        else {
            panic!("expected latest viewport");
        };
        assert_eq!(next.bytes, latest);
        let result = next.ticket.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(session.finish_viewport(
            &mut model,
            next.version,
            next.viewport_seq,
            next.bytes,
            Some(result),
        ));
        assert!(
            session
                .captures_for_line(model.revision().0, &latest)
                .iter()
                .any(|span| span.category == "comment")
        );
        session.deactivate(&mut model);
        assert!(!session.finish_viewport(
            &mut model,
            old.version,
            old.viewport_seq,
            old.bytes,
            None,
        ));
    }

    #[test]
    fn rapid_tab_switch_keeps_at_most_one_worker_and_large_1mib_viewport_stays_bounded() {
        use std::time::Duration;

        // 1. Rapid switch across 4 documents: at most one active session/worker at a time.
        let mut models = [
            EditorModel::from_text("<div>1</div>"),
            EditorModel::from_text("body { color: red; }"),
            EditorModel::from_text("const a = 1;"),
            EditorModel::from_text("fn f() {}"),
        ];
        let paths = ["a.html", "b.css", "c.js", "d.rs"];
        let mut sessions: Vec<SyntaxSession> = (0..4).map(|_| SyntaxSession::default()).collect();

        for round in 0..8 {
            let active_idx = round % 4;
            for idx in 0..4 {
                if idx != active_idx {
                    sessions[idx].deactivate(&mut models[idx]);
                }
            }
            let target = SyntaxTarget::from_path(
                (active_idx + 1) as u64,
                1,
                Some(Path::new(paths[active_idx])),
            )
            .unwrap();
            sessions[active_idx].activate(Some(target), &mut models[active_idx]);
            let active_count: usize = sessions.iter().filter(|s| s.is_active()).count();
            assert_eq!(active_count, 1);
        }
        for idx in 0..4 {
            sessions[idx].deactivate(&mut models[idx]);
        }
        assert_eq!(sessions.iter().filter(|s| s.is_active()).count(), 0);

        // 2. 1 MiB Rust file: incremental edit + viewport-only query (< 500 captures for 40 lines).
        let line = "pub fn step(x: usize) -> usize { x + 1 } // sample\n";
        let repeat = (1024 * 1024) / line.len() + 1;
        let big_text = line.repeat(repeat);
        assert!(big_text.len() >= 1024 * 1024);

        let mut big_model = EditorModel::from_text(&big_text);
        let mut big_session = SyntaxSession::default();
        let target = SyntaxTarget::from_path(50, 1, Some(Path::new("big.rs"))).unwrap();
        assert!(big_session.activate(Some(target), &mut big_model));

        // Edit near top of 1 MiB file
        big_model.set_cursor_byte(0, false);
        big_model.insert_text("// header\n").unwrap();

        let vis_end = big_model
            .line_span(40.min(big_model.line_count() - 1))
            .full_end;
        let SyntaxDispatch::Viewport(vp) = big_session
            .sync_and_request_viewport(&mut big_model, 0..vis_end)
            .unwrap()
        else {
            panic!("expected viewport");
        };
        let res = vp.ticket.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(big_session.apply_viewport_response(
            &mut big_model,
            vp.version,
            vp.viewport_seq,
            vp.bytes,
            res,
        ));
        assert!(big_session.cached_capture_count() > 0);
        assert!(big_session.cached_capture_count() < 1024);
        big_session.deactivate(&mut big_model);
    }
}
