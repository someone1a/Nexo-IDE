//! Native GPUI Emmet live suggestion/preview popup state & widget (`A-027-S02`).
//!
//! Reuses the shared GPUI completion popup visual conventions (`path_completion_ui` / `lsp_ui`)
//! to show bounded Emmet expansion suggestions and multi-line HTML/Angular/CSS previews beside
//! the cursor, supporting `Tab`, `Enter`, arrow keys, `Escape`, `Ctrl+Space`, and mouse click
//! without interfering with active IME composition, Path IntelliSense, Unicode boundaries, or
//! Emmet tab-stop traversal.

use gpui::{
    AnyElement, App, FontWeight, MouseButton, MouseUpEvent, SharedString, Window, div, prelude::*,
    px,
};

use crate::emmet::{
    EmmetLanguage, EmmetOptions, expand_abbreviation, extract_abbreviation_at_cursor,
};
use crate::theme::Theme;
use crate::web_editing::WebEditLanguage;

/// Maximum preview characters shown inline in a single popup row.
pub const MAX_EMMET_PREVIEW_CHARS: usize = 56;
/// Maximum lines and characters rendered in the expanded HTML preview footer.
pub const MAX_EMMET_EXPANDED_LINES: usize = 5;
pub const MAX_EMMET_EXPANDED_CHARS: usize = 240;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmmetPopupSuggestion {
    pub abbreviation: String,
    pub preview: String,
    pub expanded_preview: String,
    pub badge: &'static str,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EmmetPopupState {
    pub open: bool,
    pub query: String,
    pub suggestions: Vec<EmmetPopupSuggestion>,
    pub selected_idx: usize,
}

impl EmmetPopupState {
    pub fn dismiss(&mut self) {
        self.open = false;
        self.query.clear();
        self.suggestions.clear();
        self.selected_idx = 0;
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.suggestions.len();
        if !self.open || len == 0 {
            return;
        }
        self.selected_idx = (self.selected_idx as isize + delta).rem_euclid(len as isize) as usize;
    }

    pub fn selected(&self) -> Option<&EmmetPopupSuggestion> {
        self.open
            .then(|| self.suggestions.get(self.selected_idx))
            .flatten()
    }

    /// Updates live popup preview candidates from `line_before_cursor`, suppressing during
    /// active IME composition, non-empty selection, or active Path IntelliSense popup.
    pub fn refresh_from_line(
        &mut self,
        line_before_cursor: &str,
        web_lang: WebEditLanguage,
        has_active_ime: bool,
        has_selection: bool,
        path_popup_open: bool,
    ) {
        if has_active_ime || has_selection || path_popup_open {
            self.dismiss();
            return;
        }
        let Some(emmet_lang) = emmet_lang_for(web_lang) else {
            self.dismiss();
            return;
        };
        let Some((_, abbr)) = extract_abbreviation_at_cursor(line_before_cursor, emmet_lang) else {
            self.dismiss();
            return;
        };
        let options = EmmetOptions {
            indent_unit: "    ".to_string(),
            base_indent: String::new(),
            self_closing_slash: emmet_lang == EmmetLanguage::Jsx,
        };
        let Ok(expanded) = expand_abbreviation(abbr, emmet_lang, &options) else {
            self.dismiss();
            return;
        };

        let mut items = vec![EmmetPopupSuggestion {
            abbreviation: abbr.to_string(),
            preview: compact_preview(&expanded.text),
            expanded_preview: bounded_expanded_preview(&expanded.text),
            badge: badge_for(emmet_lang),
        }];

        if matches!(emmet_lang, EmmetLanguage::Angular) {
            for kw in ["ngif", "ngfor", "ngswitch"] {
                if kw != abbr
                    && kw.starts_with(abbr)
                    && let Ok(extra) = expand_abbreviation(kw, emmet_lang, &options)
                {
                    items.push(EmmetPopupSuggestion {
                        abbreviation: kw.to_string(),
                        preview: compact_preview(&extra.text),
                        expanded_preview: bounded_expanded_preview(&extra.text),
                        badge: "ng",
                    });
                }
            }
        }

        self.query = abbr.to_string();
        self.suggestions = items;
        self.selected_idx = 0;
        self.open = true;
    }
}

fn emmet_lang_for(lang: WebEditLanguage) -> Option<EmmetLanguage> {
    match lang {
        WebEditLanguage::Html => Some(EmmetLanguage::Html),
        WebEditLanguage::Angular => Some(EmmetLanguage::Angular),
        WebEditLanguage::React => Some(EmmetLanguage::Jsx),
        WebEditLanguage::Css => Some(EmmetLanguage::Css),
        WebEditLanguage::Scss => Some(EmmetLanguage::Scss),
        _ => None,
    }
}

fn badge_for(lang: EmmetLanguage) -> &'static str {
    match lang {
        EmmetLanguage::Html => "emmet",
        EmmetLanguage::Angular => "ng",
        EmmetLanguage::Jsx => "jsx",
        EmmetLanguage::Css => "css",
        EmmetLanguage::Scss => "scss",
    }
}

fn compact_preview(raw: &str) -> String {
    let single_line: String = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::new();
    for (idx, ch) in single_line.chars().enumerate() {
        if idx >= MAX_EMMET_PREVIEW_CHARS {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn bounded_expanded_preview(raw: &str) -> String {
    let mut lines = Vec::new();
    let mut truncated = false;
    let mut total_chars = 0usize;
    for (idx, line) in raw.lines().enumerate() {
        if idx >= MAX_EMMET_EXPANDED_LINES {
            truncated = true;
            break;
        }
        let remaining = MAX_EMMET_EXPANDED_CHARS.saturating_sub(total_chars);
        if remaining == 0 {
            truncated = true;
            break;
        }
        let taken: String = line.chars().take(remaining).collect();
        if taken.chars().count() < line.chars().count() {
            truncated = true;
        }
        total_chars += taken.chars().count();
        lines.push(taken);
    }
    let mut out = lines.join("\n");
    if truncated {
        out.push_str("\n…");
    }
    out
}

/// Renders the interactive Emmet suggestion popup with expanded preview and row click handlers.
pub fn render_emmet_popup_with_click<F, H>(
    state: &EmmetPopupState,
    theme: &Theme,
    mut make_click: Option<F>,
) -> Option<AnyElement>
where
    F: FnMut(usize) -> H,
    H: Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
{
    if !state.open || state.suggestions.is_empty() {
        return None;
    }
    let t = &theme.tokens;
    let mut container = div()
        .id("emmet-completion-popup")
        .w(px(400.))
        .bg(t.bg_elevated.to_gpui())
        .border_1()
        .border_color(t.border_strong.to_gpui())
        .rounded(px(6.))
        .p(px(4.))
        .flex()
        .flex_col()
        .gap(px(4.));

    let mut list = div().flex().flex_col().gap(px(2.));
    for (idx, item) in state.suggestions.iter().take(6).enumerate() {
        let selected = idx == state.selected_idx;
        let click_handler = make_click.as_mut().map(|f| f(idx));
        let row = div()
            .id(("emmet-popup-row", idx))
            .cursor_pointer()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.))
            .bg(if selected {
                t.bg_selection.to_gpui()
            } else {
                t.bg_elevated.to_gpui()
            })
            .hover(|s| s.bg(t.bg_hover.to_gpui()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .when_some(click_handler, |el, handler| {
                el.on_mouse_up(MouseButton::Left, handler)
            })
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
                        div()
                            .px(px(4.))
                            .py(px(1.))
                            .rounded(px(3.))
                            .bg(t.bg_subtle.to_gpui())
                            .text_size(px(10.))
                            .text_color(t.accent_primary.to_gpui())
                            .child(item.badge),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(t.fg_primary.to_gpui())
                            .child(SharedString::from(item.abbreviation.clone())),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(t.fg_muted.to_gpui())
                    .child(SharedString::from(item.preview.clone())),
            );
        list = list.child(row);
    }

    container = container.child(list);

    if let Some(selected) = state.selected() {
        container = container.child(
            div()
                .id("emmet-expanded-preview")
                .border_t_1()
                .border_color(t.border_subtle.to_gpui())
                .px(px(8.))
                .py(px(6.))
                .bg(t.bg_subtle.to_gpui())
                .rounded(px(4.))
                .text_size(px(11.))
                .text_color(t.fg_secondary.to_gpui())
                .child(SharedString::from(selected.expanded_preview.clone())),
        );
    }

    Some(container.into_any_element())
}

type NoopClickFactory = fn(usize) -> fn(&MouseUpEvent, &mut Window, &mut App);

/// Renders the Emmet visual suggestion & live preview popup reusing Nexo's completion popup styling.
pub fn render_emmet_popup(state: &EmmetPopupState, theme: &Theme) -> Option<AnyElement> {
    let dummy: Option<NoopClickFactory> = None;
    render_emmet_popup_with_click(state, theme, dummy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeId;
    use gpui::{App, Application, Bounds, WindowBounds, WindowOptions, size};
    use std::sync::{Arc, Mutex};

    #[test]
    fn emmet_popup_previews_angular_html_css_and_respects_guards() {
        let mut state = EmmetPopupState::default();
        state.refresh_from_line("    ul>li*2", WebEditLanguage::Html, false, false, false);
        assert!(state.open);
        assert_eq!(state.selected().unwrap().badge, "emmet");
        assert!(state.selected().unwrap().preview.contains("<ul>"));
        assert!(
            state
                .selected()
                .unwrap()
                .expanded_preview
                .contains("<ul>\n    <li></li>")
        );

        // Angular prefix shows matching @if / @for suggestions.
        state.refresh_from_line("ng", WebEditLanguage::Angular, false, false, false);
        assert!(state.open);
        assert!(state.suggestions.iter().any(|s| s.abbreviation == "ngif"));
        assert!(state.suggestions.iter().any(|s| s.abbreviation == "ngfor"));

        // IME or Path IntelliSense active must dismiss cleanly.
        state.refresh_from_line("div", WebEditLanguage::Html, true, false, false);
        assert!(!state.open);
        state.refresh_from_line("div", WebEditLanguage::Html, false, false, true);
        assert!(!state.open);
    }

    #[test]
    fn gpui_emmet_popup_renders_offscreen() {
        let mut state = EmmetPopupState::default();
        state.refresh_from_line("ul>li*2", WebEditLanguage::Html, false, false, false);
        let rendered: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));
        let capture = Arc::clone(&rendered);

        Application::new().run(move |cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(460.0), px(240.0)), cx);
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
                        cx.new(|_| PreviewHost {
                            state: state.clone(),
                            theme,
                        })
                    },
                )
                .expect("open offscreen emmet popup window");
            let any_win: gpui::AnyWindowHandle = win.into();
            let _ = cx.update_window(any_win, |_, w, cx| w.draw(cx));
            *capture.lock().unwrap() = true;
            cx.quit();
        });

        assert!(*rendered.lock().unwrap());
    }

    struct PreviewHost {
        state: EmmetPopupState,
        theme: Theme,
    }

    impl Render for PreviewHost {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div().child(render_emmet_popup(&self.state, &self.theme).unwrap())
        }
    }
}
