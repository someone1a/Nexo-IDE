//! Native GPUI Path IntelliSense syntactic extractor, state machine, and popup (`A-028`).
//!
//! Works directly with the cached workspace `FileIndex` bridge (`C-028`) off the UI thread,
//! detecting relative `./` and `../` prefixes inside TS/JS imports, Angular `templateUrl`/
//! `styleUrl`, HTML resource attributes, and CSS `url(...)`, applying verified UTF-8 atomic
//! edits and continuing folder drill-down when selecting directories.

use std::ops::Range;

use gpui::{AnyElement, FontWeight, SharedString, div, prelude::*, px};
use nexo_contracts::explorer::{PathContext, PathSuggestion};
use nexo_contracts::{DocumentId, Revision};

use crate::editor::EditorModel;
use crate::theme::Theme;
use crate::web_editing::WebEditLanguage;

pub const MAX_PATH_SUGGESTIONS: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RelativePathPrefix {
    pub rel_range_in_line: Range<usize>,
    pub prefix: String,
    pub context: PathContext,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PathQueryIdentity {
    pub workspace_epoch: u64,
    pub document: DocumentId,
    pub generation: u64,
    pub revision: Revision,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingPathQuery {
    pub serial: u64,
    pub identity: PathQueryIdentity,
    pub doc_range: Range<usize>,
    pub prefix: String,
    pub context: PathContext,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApplyPathOutcome {
    Ignored,
    CompletedFile,
    ContinueDirectory,
}

#[derive(Debug, Default)]
pub struct PathCompletionState {
    pub open: bool,
    pub loading: bool,
    pub next_serial: u64,
    pub pending: Option<PendingPathQuery>,
    pub active_identity: Option<PathQueryIdentity>,
    pub doc_range: Range<usize>,
    pub prefix: String,
    pub context: Option<PathContext>,
    pub suggestions: Vec<PathSuggestion>,
    pub selected_idx: usize,
}

/// Detects a relative `./` or `../` path prefix inside a literal or CSS `url(...)` on the
/// slice of the current line strictly before the cursor.
pub fn extract_relative_path_prefix(
    line_before_cursor: &str,
    lang: WebEditLanguage,
) -> Option<RelativePathPrefix> {
    let base_context = match lang {
        WebEditLanguage::TypeScript | WebEditLanguage::React => PathContext::TypeScriptImport,
        WebEditLanguage::JavaScript => PathContext::JavaScriptImport,
        WebEditLanguage::Html | WebEditLanguage::Angular => PathContext::HtmlResource,
        WebEditLanguage::Css | WebEditLanguage::Scss => PathContext::CssResource,
        _ => return None,
    };

    // Walk backwards to locate the nearest unclosed quote (`'`, `"`, `` ` ``) or `url(`.
    let bytes = line_before_cursor.as_bytes();
    let mut start = None;
    let mut opener = b'\0';
    for (idx, ch) in line_before_cursor.char_indices().rev() {
        match ch {
            '\'' | '"' | '`' => {
                // Skip escaped quotes like `\"`.
                if idx > 0 && bytes[idx - 1] == b'\\' {
                    continue;
                }
                start = Some(idx + 1);
                opener = ch as u8;
                break;
            }
            '(' if matches!(lang, WebEditLanguage::Css | WebEditLanguage::Scss) => {
                if line_before_cursor[..idx]
                    .to_ascii_lowercase()
                    .ends_with("url")
                {
                    start = Some(idx + 1);
                    opener = b'(';
                    break;
                }
            }
            '\n' | '\r' => return None,
            _ => {}
        }
    }

    let content_start = start?;
    let raw = &line_before_cursor[content_start..];
    // For CSS `url( ./foo )`, allow optional leading spaces after `(`.
    let (trimmed_offset, candidate) = if opener == b'(' {
        let ws = raw
            .char_indices()
            .find(|(_, c)| !c.is_ascii_whitespace())
            .map(|(i, _)| i)
            .unwrap_or(raw.len());
        (content_start + ws, &raw[ws..])
    } else {
        (content_start, raw)
    };

    if !(candidate.starts_with("./") || candidate.starts_with("../")) {
        return None;
    }
    if candidate
        .chars()
        .any(|c| c.is_control() || matches!(c, '\\' | ':' | '"' | '\'' | '?' | '#' | '%' | ' '))
    {
        return None;
    }

    let prefix_before_opener = line_before_cursor[..content_start.saturating_sub(1)]
        .trim_end()
        .to_ascii_lowercase();
    // Inside Angular TS component decorators, `templateUrl:` / `styleUrl:` point to templates/styles.
    let context = if matches!(base_context, PathContext::TypeScriptImport) {
        if prefix_before_opener.ends_with("templateurl:") {
            PathContext::HtmlResource
        } else if prefix_before_opener.ends_with("styleurl:")
            || prefix_before_opener.contains("styleurls:")
        {
            PathContext::CssResource
        } else {
            base_context
        }
    } else {
        base_context
    };

    Some(RelativePathPrefix {
        rel_range_in_line: trimmed_offset..line_before_cursor.len(),
        prefix: candidate.to_owned(),
        context,
    })
}

impl PathCompletionState {
    pub fn begin_query(
        &mut self,
        identity: PathQueryIdentity,
        doc_range: Range<usize>,
        prefix: String,
        context: PathContext,
    ) -> u64 {
        self.next_serial = self.next_serial.saturating_add(1);
        let serial = self.next_serial;
        self.loading = true;
        self.pending = Some(PendingPathQuery {
            serial,
            identity,
            doc_range,
            prefix,
            context,
        });
        serial
    }

    pub fn accept_response(
        &mut self,
        serial: u64,
        live_identity: PathQueryIdentity,
        has_active_ime: bool,
        mut candidates: Vec<PathSuggestion>,
    ) -> bool {
        if has_active_ime {
            self.dismiss();
            return false;
        }
        let Some(pending) = self.pending.take() else {
            return false;
        };
        if pending.serial != serial || pending.identity != live_identity {
            return false;
        }
        if candidates.len() > MAX_PATH_SUGGESTIONS {
            candidates.truncate(MAX_PATH_SUGGESTIONS);
        }
        self.loading = false;
        if candidates.is_empty() {
            self.open = false;
            self.suggestions.clear();
            self.selected_idx = 0;
            return false;
        }
        self.active_identity = Some(live_identity);
        self.doc_range = pending.doc_range;
        self.prefix = pending.prefix;
        self.context = Some(pending.context);
        self.suggestions = candidates;
        self.selected_idx = 0;
        self.open = true;
        true
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.suggestions.len();
        if !self.open || len == 0 {
            return;
        }
        let next = (self.selected_idx as isize + delta).rem_euclid(len as isize) as usize;
        self.selected_idx = next;
    }

    pub fn selected_candidate(&self) -> Option<&PathSuggestion> {
        self.open
            .then(|| self.suggestions.get(self.selected_idx))
            .flatten()
    }

    /// Applies the currently highlighted candidate atomically after validating IME, revision, and UTF-8 range.
    pub fn apply_selected_to_model(
        &mut self,
        model: &mut EditorModel,
        live_identity: PathQueryIdentity,
    ) -> Result<ApplyPathOutcome, &'static str> {
        if !self.open || model.is_read_only() {
            return Ok(ApplyPathOutcome::Ignored);
        }
        if model.marked_range().is_some() || model.has_provisional_composition() {
            self.dismiss();
            return Err("Finaliza la composición IME activa antes de insertar la ruta.");
        }
        let Some(active_id) = self.active_identity else {
            return Ok(ApplyPathOutcome::Ignored);
        };
        if active_id != live_identity || model.revision() != live_identity.revision {
            self.dismiss();
            return Err("El buffer cambió antes de insertar la sugerencia de ruta.");
        }
        let Some((chosen_insert, chosen_is_dir)) = self
            .selected_candidate()
            .map(|c| (c.insert.clone(), c.is_directory))
        else {
            return Ok(ApplyPathOutcome::Ignored);
        };
        let range = self.doc_range.clone();
        if !model.validate_utf8_range(&range) || model.cursor_byte() != range.end {
            self.dismiss();
            return Err("El rango de ruta ya no coincide con el cursor actual.");
        }

        let new_cursor = range.start + chosen_insert.len();
        model
            .replace_range_bytes(range, &chosen_insert)
            .map_err(|_| "Error al reemplazar la ruta.")?;
        model.set_cursor_byte(new_cursor, false);
        self.dismiss();

        Ok(if chosen_is_dir {
            ApplyPathOutcome::ContinueDirectory
        } else {
            ApplyPathOutcome::CompletedFile
        })
    }

    pub fn dismiss(&mut self) {
        self.open = false;
        self.loading = false;
        self.pending = None;
        self.suggestions.clear();
        self.selected_idx = 0;
    }

    pub fn cancel_for_workspace_switch(&mut self) {
        self.next_serial = self.next_serial.saturating_add(1);
        self.active_identity = None;
        self.dismiss();
    }
}

/// Renders the Path IntelliSense popup distinguishing directories (trailing `/`) from files.
pub fn render_path_completion_popup(
    state: &PathCompletionState,
    theme: &Theme,
) -> Option<AnyElement> {
    if !state.open || state.suggestions.is_empty() {
        return None;
    }
    let t = &theme.tokens;
    let mut list = div()
        .id("path-completion-popup")
        .w(px(320.))
        .bg(t.bg_elevated.to_gpui())
        .border_1()
        .border_color(t.border_strong.to_gpui())
        .rounded(px(6.))
        .p(px(4.))
        .flex()
        .flex_col()
        .gap(px(2.));

    for (idx, item) in state.suggestions.iter().take(12).enumerate() {
        let selected = idx == state.selected_idx;
        let badge = if item.is_directory { "dir" } else { "file" };
        list = list.child(
            div()
                .id(("path-comp-row", idx))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(4.))
                .bg(if selected {
                    t.bg_selection.to_gpui()
                } else {
                    t.bg_elevated.to_gpui()
                })
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(t.fg_primary.to_gpui())
                        .child(SharedString::from(item.insert.clone())),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(if item.is_directory {
                            t.accent_primary.to_gpui()
                        } else {
                            t.fg_muted.to_gpui()
                        })
                        .child(badge),
                ),
        );
    }

    Some(list.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeId;
    use gpui::{App, Application, Bounds, WindowBounds, WindowOptions, size};
    use std::sync::{Arc, Mutex};

    #[test]
    fn extracts_relative_paths_across_ts_angular_html_css_and_rejects_unsafe() {
        let ts = extract_relative_path_prefix(
            "import { View } from './views/d",
            WebEditLanguage::TypeScript,
        )
        .unwrap();
        assert_eq!(ts.prefix, "./views/d");
        assert_eq!(ts.context, PathContext::TypeScriptImport);

        let ang_tpl = extract_relative_path_prefix(
            "  templateUrl: './download.h",
            WebEditLanguage::TypeScript,
        )
        .unwrap();
        assert_eq!(ang_tpl.prefix, "./download.h");
        assert_eq!(ang_tpl.context, PathContext::HtmlResource);

        let ang_css = extract_relative_path_prefix(
            "  styleUrls: ['../styles/app.",
            WebEditLanguage::TypeScript,
        )
        .unwrap();
        assert_eq!(ang_css.context, PathContext::CssResource);

        let html =
            extract_relative_path_prefix("<img src=\"../../assets/lo", WebEditLanguage::Angular)
                .unwrap();
        assert_eq!(html.prefix, "../../assets/lo");
        assert_eq!(html.context, PathContext::HtmlResource);

        let css = extract_relative_path_prefix("  background: url(../img/", WebEditLanguage::Scss)
            .unwrap();
        assert_eq!(css.prefix, "../img/");
        assert_eq!(css.context, PathContext::CssResource);

        assert!(
            extract_relative_path_prefix("import x from 'lodash", WebEditLanguage::TypeScript)
                .is_none()
        );
        assert!(
            extract_relative_path_prefix("import x from './a\\b", WebEditLanguage::TypeScript)
                .is_none()
        );
    }

    #[test]
    fn path_completion_applies_directory_drilldown_atomic_undo_and_ime_guard() {
        let mut model = EditorModel::from_text("import { x } from './v';\n");
        let cur = "import { x } from './v".len();
        model.set_cursor_byte(cur, false);

        let id = PathQueryIdentity {
            workspace_epoch: 1,
            document: DocumentId(5),
            generation: 1,
            revision: model.revision(),
        };
        let mut state = PathCompletionState::default();
        let range = "import { x } from '".len()..cur;
        let s1 = state.begin_query(
            id,
            range.clone(),
            "./v".into(),
            PathContext::TypeScriptImport,
        );

        // Stale serial is ignored cleanly.
        assert!(!state.accept_response(
            s1 + 1,
            id,
            false,
            vec![PathSuggestion {
                insert: "./views/".into(),
                is_directory: true,
            }],
        ));

        let s2 = state.begin_query(id, range, "./v".into(), PathContext::TypeScriptImport);
        assert!(state.accept_response(
            s2,
            id,
            false,
            vec![
                PathSuggestion {
                    insert: "./views/".into(),
                    is_directory: true,
                },
                PathSuggestion {
                    insert: "./vendor".into(),
                    is_directory: false,
                },
            ],
        ));

        // Selecting directory inserts trailing `/` and requests continuation.
        assert_eq!(
            state.apply_selected_to_model(&mut model, id).unwrap(),
            ApplyPathOutcome::ContinueDirectory
        );
        assert_eq!(model.text(), "import { x } from './views/';\n");
        assert_eq!(model.cursor_byte(), "import { x } from './views/".len());

        // Single undo restores typed prefix atomically.
        assert!(model.undo().unwrap());
        assert_eq!(model.text(), "import { x } from './v';\n");

        // Active IME blocks apply.
        let mut ime = EditorModel::from_text("import ''");
        ime.set_cursor_byte(8, false);
        ime.replace_and_mark_text_utf16(None, "./a", None).unwrap();
        let ime_id = PathQueryIdentity {
            workspace_epoch: 1,
            document: DocumentId(5),
            generation: 1,
            revision: ime.revision(),
        };
        let s_ime = state.begin_query(ime_id, 8..11, "./a".into(), PathContext::TypeScriptImport);
        assert!(!state.accept_response(
            s_ime,
            ime_id,
            true,
            vec![PathSuggestion {
                insert: "./app".into(),
                is_directory: false,
            }],
        ));
    }

    #[test]
    fn gpui_path_completion_popup_renders_offscreen() {
        let mut state = PathCompletionState::default();
        let id = PathQueryIdentity {
            workspace_epoch: 1,
            document: DocumentId(1),
            generation: 1,
            revision: Revision(1),
        };
        let s = state.begin_query(id, 0..2, "./".into(), PathContext::HtmlResource);
        assert!(state.accept_response(
            s,
            id,
            false,
            vec![
                PathSuggestion {
                    insert: "./views/".into(),
                    is_directory: true,
                },
                PathSuggestion {
                    insert: "./logo.svg".into(),
                    is_directory: false,
                },
            ],
        ));
        let ok = Arc::new(Mutex::new(false));
        let ok_cap = Arc::clone(&ok);
        Application::new().run(move |cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(400.0), px(220.0)), cx);
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    move |_, cx| {
                        let theme = Theme::builtin(ThemeId::Obsidian);
                        let el = render_path_completion_popup(&state, &theme).unwrap();
                        cx.new(|_| Host { child: Some(el) })
                    },
                )
                .expect("open offscreen path completion window");
            let any_win: gpui::AnyWindowHandle = win.into();
            let _ = cx.update_window(any_win, |_, window, cx| window.draw(cx));
            *ok_cap.lock().unwrap() = true;
            cx.quit();
        });
        assert!(*ok.lock().unwrap());
    }

    struct Host {
        child: Option<AnyElement>,
    }

    impl Render for Host {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div().child(
                self.child
                    .take()
                    .unwrap_or_else(|| div().into_any_element()),
            )
        }
    }
}
