//! Semantic design tokens and built-in theme loader for Nexo IDE.

use std::collections::HashMap;

use gpui::Rgba;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeId {
    Obsidian,
    Daylight,
    HighContrast,
}

impl ThemeId {
    pub const ALL: [Self; 3] = [Self::Obsidian, Self::Daylight, Self::HighContrast];

    pub fn next(self) -> Self {
        match self {
            Self::Obsidian => Self::Daylight,
            Self::Daylight => Self::HighContrast,
            Self::HighContrast => Self::Obsidian,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Obsidian => "Nexo Obsidian",
            Self::Daylight => "Nexo Daylight",
            Self::HighContrast => "Nexo High Contrast",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::Obsidian => "nexo-obsidian",
            Self::Daylight => "nexo-daylight",
            Self::HighContrast => "nexo-high-contrast",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "nexo-obsidian" | "obsidian" => Some(Self::Obsidian),
            "nexo-daylight" | "daylight" => Some(Self::Daylight),
            "nexo-high-contrast" | "high-contrast" => Some(Self::HighContrast),
            _ => None,
        }
    }
}

/// Packed `0xRRGGBBAA` color token convertible directly to `gpui::Rgba`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ColorToken(pub u32);

impl ColorToken {
    pub fn to_gpui(self) -> Rgba {
        gpui::rgba(self.0)
    }

    pub fn parse_hex(raw: &str) -> Result<Self, ThemeError> {
        let hex = raw
            .strip_prefix('#')
            .ok_or_else(|| ThemeError::InvalidColor(raw.to_string()))?;
        let packed = match hex.len() {
            6 => {
                let rgb = u32::from_str_radix(hex, 16)
                    .map_err(|_| ThemeError::InvalidColor(raw.to_string()))?;
                (rgb << 8) | 0xFF
            }
            8 => u32::from_str_radix(hex, 16)
                .map_err(|_| ThemeError::InvalidColor(raw.to_string()))?,
            _ => return Err(ThemeError::InvalidColor(raw.to_string())),
        };
        Ok(Self(packed))
    }

    fn rgb_channels(self) -> (u8, u8, u8) {
        (
            ((self.0 >> 24) & 0xFF) as u8,
            ((self.0 >> 16) & 0xFF) as u8,
            ((self.0 >> 8) & 0xFF) as u8,
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ThemeError {
    InvalidJson(String),
    MissingField(&'static str),
    InvalidColor(String),
}

impl std::fmt::Display for ThemeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidJson(msg) => write!(f, "invalid theme json: {msg}"),
            Self::MissingField(key) => write!(f, "missing theme field: {key}"),
            Self::InvalidColor(val) => write!(f, "invalid hex color: {val}"),
        }
    }
}

impl std::error::Error for ThemeError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemeTokens {
    pub bg_canvas: ColorToken,
    pub bg_surface: ColorToken,
    pub bg_elevated: ColorToken,
    pub bg_subtle: ColorToken,
    pub bg_hover: ColorToken,
    pub bg_selection: ColorToken,
    pub bg_scrim: ColorToken,
    pub fg_primary: ColorToken,
    pub fg_secondary: ColorToken,
    pub fg_muted: ColorToken,
    pub fg_inverse: ColorToken,
    pub border_subtle: ColorToken,
    pub border_strong: ColorToken,
    pub border_focus: ColorToken,
    pub accent_primary: ColorToken,
    pub accent_primary_hover: ColorToken,
    pub status_info: ColorToken,
    pub status_success: ColorToken,
    pub status_warning: ColorToken,
    pub status_danger: ColorToken,
    pub diff_added_bg: ColorToken,
    pub diff_removed_bg: ColorToken,
    pub diff_modified_gutter: ColorToken,
    pub syntax_keyword: ColorToken,
    pub syntax_type: ColorToken,
    pub syntax_function: ColorToken,
    pub syntax_string: ColorToken,
    pub syntax_number: ColorToken,
    pub syntax_constant: ColorToken,
    pub syntax_variable: ColorToken,
    pub syntax_operator: ColorToken,
    pub syntax_comment: ColorToken,
    pub syntax_punctuation: ColorToken,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub appearance: String,
    pub tokens: ThemeTokens,
}

impl Theme {
    pub fn builtin(id: ThemeId) -> Self {
        let json = match id {
            ThemeId::Obsidian => include_str!("../../../themes/nexo-obsidian.json"),
            ThemeId::Daylight => include_str!("../../../themes/nexo-daylight.json"),
            ThemeId::HighContrast => include_str!("../../../themes/nexo-high-contrast.json"),
        };
        Self::from_json(json).expect("built-in Nexo theme JSON must be valid")
    }

    pub fn from_json(input: &str) -> Result<Self, ThemeError> {
        let pairs = parse_string_pairs(input)?;
        let get = |key: &'static str| -> Result<&str, ThemeError> {
            pairs
                .get(key)
                .map(String::as_str)
                .ok_or(ThemeError::MissingField(key))
        };
        let color = |key: &'static str| -> Result<ColorToken, ThemeError> {
            ColorToken::parse_hex(get(key)?)
        };

        Ok(Self {
            id: get("id")?.to_string(),
            name: get("name")?.to_string(),
            appearance: get("appearance")?.to_string(),
            tokens: ThemeTokens {
                bg_canvas: color("bg.canvas")?,
                bg_surface: color("bg.surface")?,
                bg_elevated: color("bg.elevated")?,
                bg_subtle: color("bg.subtle")?,
                bg_hover: color("bg.hover")?,
                bg_selection: color("bg.selection")?,
                bg_scrim: color("bg.scrim")?,
                fg_primary: color("fg.primary")?,
                fg_secondary: color("fg.secondary")?,
                fg_muted: color("fg.muted")?,
                fg_inverse: color("fg.inverse")?,
                border_subtle: color("border.subtle")?,
                border_strong: color("border.strong")?,
                border_focus: color("border.focus")?,
                accent_primary: color("accent.primary")?,
                accent_primary_hover: color("accent.primaryHover")?,
                status_info: color("status.info")?,
                status_success: color("status.success")?,
                status_warning: color("status.warning")?,
                status_danger: color("status.danger")?,
                diff_added_bg: color("diff.addedBg")?,
                diff_removed_bg: color("diff.removedBg")?,
                diff_modified_gutter: color("diff.modifiedGutter")?,
                syntax_keyword: color("syntax.keyword")?,
                syntax_type: color("syntax.type")?,
                syntax_function: color("syntax.function")?,
                syntax_string: color("syntax.string")?,
                syntax_number: color("syntax.number")?,
                syntax_constant: color("syntax.constant")?,
                syntax_variable: color("syntax.variable")?,
                syntax_operator: color("syntax.operator")?,
                syntax_comment: color("syntax.comment")?,
                syntax_punctuation: color("syntax.punctuation")?,
            },
        })
    }
}

/// Extract `"key": "value"` pairs from Nexo theme JSON without external serde dependencies.
fn parse_string_pairs(input: &str) -> Result<HashMap<String, String>, ThemeError> {
    let mut map = HashMap::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    let read_string = |idx: &mut usize| -> Result<String, ThemeError> {
        if *idx >= bytes.len() || bytes[*idx] != b'"' {
            return Err(ThemeError::InvalidJson("expected quote".into()));
        }
        *idx += 1;
        let start = *idx;
        while *idx < bytes.len() && bytes[*idx] != b'"' {
            if bytes[*idx] == b'\\' {
                return Err(ThemeError::InvalidJson("unsupported escape".into()));
            }
            *idx += 1;
        }
        if *idx >= bytes.len() {
            return Err(ThemeError::InvalidJson("unterminated string".into()));
        }
        let s = std::str::from_utf8(&bytes[start..*idx])
            .map_err(|_| ThemeError::InvalidJson("invalid utf-8".into()))?
            .to_string();
        *idx += 1;
        Ok(s)
    };

    while i < bytes.len() {
        while i < bytes.len() && bytes[i] != b'"' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key = read_string(&mut i)?;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b':' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'"' {
            let val = read_string(&mut i)?;
            map.insert(key, val);
        }
    }

    if map.is_empty() {
        return Err(ThemeError::InvalidJson("no entries parsed".into()));
    }
    Ok(map)
}

pub fn relative_luminance(color: ColorToken) -> f64 {
    let (r, g, b) = color.rgb_channels();
    let linearize = |channel: u8| -> f64 {
        let c = f64::from(channel) / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linearize(r) + 0.7152 * linearize(g) + 0.0722 * linearize(b)
}

pub fn wcag_contrast_ratio(fg: ColorToken, bg: ColorToken) -> f64 {
    let l1 = relative_luminance(fg);
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_themes_parse_and_meet_wcag_contrast() {
        for id in ThemeId::ALL {
            let theme = Theme::builtin(id);
            assert_eq!(theme.id, id.slug());
            assert_eq!(theme.name, id.display_name());

            let t = &theme.tokens;
            let min_primary = if id == ThemeId::HighContrast {
                7.0
            } else {
                4.5
            };
            assert!(
                wcag_contrast_ratio(t.fg_primary, t.bg_canvas) >= min_primary,
                "{:?} fg.primary/bg.canvas contrast failed",
                id
            );
            assert!(
                wcag_contrast_ratio(t.fg_primary, t.bg_surface) >= min_primary,
                "{:?} fg.primary/bg.surface contrast failed",
                id
            );
            assert!(
                wcag_contrast_ratio(t.fg_secondary, t.bg_surface) >= 4.5,
                "{:?} fg.secondary/bg.surface contrast failed",
                id
            );
            assert!(
                wcag_contrast_ratio(t.border_focus, t.bg_surface) >= 3.0,
                "{:?} border.focus/bg.surface contrast failed",
                id
            );
        }
    }

    #[test]
    fn rejects_invalid_hex_colors() {
        let err = ColorToken::parse_hex("not-hex").unwrap_err();
        assert!(matches!(err, ThemeError::InvalidColor(_)));
    }
}
