//! Original Nexo IDE SVG icon assets embedded via `gpui::AssetSource`.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

const ICON_ENTRIES: &[(&str, &[u8])] = &[
    (
        "icons/ai-spark.svg",
        include_bytes!("../../../assets/icons/ai-spark.svg"),
    ),
    (
        "icons/chevron-down.svg",
        include_bytes!("../../../assets/icons/chevron-down.svg"),
    ),
    (
        "icons/chevron-right.svg",
        include_bytes!("../../../assets/icons/chevron-right.svg"),
    ),
    (
        "icons/chevron-up.svg",
        include_bytes!("../../../assets/icons/chevron-up.svg"),
    ),
    (
        "icons/close.svg",
        include_bytes!("../../../assets/icons/close.svg"),
    ),
    (
        "icons/debug.svg",
        include_bytes!("../../../assets/icons/debug.svg"),
    ),
    (
        "icons/explorer.svg",
        include_bytes!("../../../assets/icons/explorer.svg"),
    ),
    (
        "icons/extensions.svg",
        include_bytes!("../../../assets/icons/extensions.svg"),
    ),
    (
        "icons/file-code.svg",
        include_bytes!("../../../assets/icons/file-code.svg"),
    ),
    (
        "icons/file.svg",
        include_bytes!("../../../assets/icons/file.svg"),
    ),
    (
        "icons/folder-open.svg",
        include_bytes!("../../../assets/icons/folder-open.svg"),
    ),
    (
        "icons/folder.svg",
        include_bytes!("../../../assets/icons/folder.svg"),
    ),
    (
        "icons/git-branch.svg",
        include_bytes!("../../../assets/icons/git-branch.svg"),
    ),
    (
        "icons/nexo-mark.svg",
        include_bytes!("../../../assets/icons/nexo-mark.svg"),
    ),
    (
        "icons/panel-bottom.svg",
        include_bytes!("../../../assets/icons/panel-bottom.svg"),
    ),
    (
        "icons/panel-left.svg",
        include_bytes!("../../../assets/icons/panel-left.svg"),
    ),
    (
        "icons/panel-right.svg",
        include_bytes!("../../../assets/icons/panel-right.svg"),
    ),
    (
        "icons/refresh.svg",
        include_bytes!("../../../assets/icons/refresh.svg"),
    ),
    (
        "icons/save.svg",
        include_bytes!("../../../assets/icons/save.svg"),
    ),
    (
        "icons/search.svg",
        include_bytes!("../../../assets/icons/search.svg"),
    ),
    (
        "icons/settings.svg",
        include_bytes!("../../../assets/icons/settings.svg"),
    ),
    (
        "icons/warning.svg",
        include_bytes!("../../../assets/icons/warning.svg"),
    ),
];

/// Declarative filename-to-icon mapping extensible by future icon themes.
pub fn icon_for_filename(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".rs")
        || lower.ends_with(".toml")
        || lower.ends_with(".json")
        || lower.ends_with(".ts")
        || lower.ends_with(".tsx")
        || lower.ends_with(".js")
        || lower.ends_with(".py")
        || lower.ends_with(".ps1")
    {
        "icons/file-code.svg"
    } else {
        "icons/file.svg"
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NexoAssets;

impl AssetSource for NexoAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICON_ENTRIES
            .iter()
            .find(|(entry, _)| *entry == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let prefix = if path.is_empty() {
            String::new()
        } else {
            format!("{}/", path.trim_end_matches('/'))
        };
        Ok(ICON_ENTRIES
            .iter()
            .filter_map(|(entry, _)| {
                entry
                    .strip_prefix(&prefix)
                    .map(|rest| SharedString::from(rest.to_string()))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_original_svg_icons_load_cleanly() {
        let assets = NexoAssets;
        let listed = assets.list("icons").expect("list icons");
        assert_eq!(listed.len(), 22);

        for (path, _) in ICON_ENTRIES {
            let bytes = assets
                .load(path)
                .expect("asset load")
                .expect("icon must exist");
            let text = std::str::from_utf8(&bytes).expect("svg utf-8");
            assert!(text.contains("<svg"), "{path} missing <svg>");
            assert!(text.contains("viewBox="), "{path} missing viewBox");
            assert!(text.contains("currentColor"), "{path} missing currentColor");
            assert!(!text.contains("http://www.w3.org/2000/svg") || !text.contains("microsoft"));
        }
    }
}
