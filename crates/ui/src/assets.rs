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
        "icons/file-angular.svg",
        include_bytes!("../../../assets/icons/file-angular.svg"),
    ),
    (
        "icons/file-code.svg",
        include_bytes!("../../../assets/icons/file-code.svg"),
    ),
    (
        "icons/file-config.svg",
        include_bytes!("../../../assets/icons/file-config.svg"),
    ),
    (
        "icons/file-css.svg",
        include_bytes!("../../../assets/icons/file-css.svg"),
    ),
    (
        "icons/file-git.svg",
        include_bytes!("../../../assets/icons/file-git.svg"),
    ),
    (
        "icons/file-html.svg",
        include_bytes!("../../../assets/icons/file-html.svg"),
    ),
    (
        "icons/file-image.svg",
        include_bytes!("../../../assets/icons/file-image.svg"),
    ),
    (
        "icons/file-js.svg",
        include_bytes!("../../../assets/icons/file-js.svg"),
    ),
    (
        "icons/file-json.svg",
        include_bytes!("../../../assets/icons/file-json.svg"),
    ),
    (
        "icons/file-markdown.svg",
        include_bytes!("../../../assets/icons/file-markdown.svg"),
    ),
    (
        "icons/file-media.svg",
        include_bytes!("../../../assets/icons/file-media.svg"),
    ),
    (
        "icons/file-python.svg",
        include_bytes!("../../../assets/icons/file-python.svg"),
    ),
    (
        "icons/file-react.svg",
        include_bytes!("../../../assets/icons/file-react.svg"),
    ),
    (
        "icons/file-rust.svg",
        include_bytes!("../../../assets/icons/file-rust.svg"),
    ),
    (
        "icons/file-scss.svg",
        include_bytes!("../../../assets/icons/file-scss.svg"),
    ),
    (
        "icons/file-toml.svg",
        include_bytes!("../../../assets/icons/file-toml.svg"),
    ),
    (
        "icons/file-ts.svg",
        include_bytes!("../../../assets/icons/file-ts.svg"),
    ),
    (
        "icons/file-yaml.svg",
        include_bytes!("../../../assets/icons/file-yaml.svg"),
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

/// Declarative folder icon mapping shared across explorer views.
pub fn icon_for_folder(expanded: bool) -> &'static str {
    if expanded {
        "icons/folder-open.svg"
    } else {
        "icons/folder.svg"
    }
}

/// Declarative filename-to-icon mapping extensible by future icon themes.
pub fn icon_for_filename(name: &str) -> &'static str {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let lower = leaf.to_ascii_lowercase();

    if is_git_file(&lower) {
        return "icons/file-git.svg";
    }
    if is_angular_file(&lower) {
        return "icons/file-angular.svg";
    }
    if is_config_file(&lower) {
        return "icons/file-config.svg";
    }

    let ext = lower
        .rsplit_once('.')
        .map(|(_, ext)| ext)
        .unwrap_or_default();
    match ext {
        "html" | "htm" | "xhtml" => "icons/file-html.svg",
        "css" => "icons/file-css.svg",
        "scss" | "sass" | "less" => "icons/file-scss.svg",
        "jsx" | "tsx" => "icons/file-react.svg",
        "js" | "mjs" | "cjs" => "icons/file-js.svg",
        "ts" | "mts" | "cts" => "icons/file-ts.svg",
        "py" | "pyi" | "pyw" => "icons/file-python.svg",
        "rs" => "icons/file-rust.svg",
        "json" | "jsonc" | "json5" => "icons/file-json.svg",
        "md" | "mdx" | "markdown" => "icons/file-markdown.svg",
        "yml" | "yaml" => "icons/file-yaml.svg",
        "toml" => "icons/file-toml.svg",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" | "bmp" | "avif" | "tif"
        | "tiff" => "icons/file-image.svg",
        "mp4" | "webm" | "mov" | "mkv" | "avi" | "m4v" | "mp3" | "wav" | "ogg" | "flac" | "m4a"
        | "aac" | "opus" => "icons/file-media.svg",
        "sh" | "bash" | "zsh" | "fish" | "ps1" | "psm1" | "bat" | "cmd" | "sql" | "graphql"
        | "gql" | "wasm" | "c" | "h" | "cpp" | "hpp" => "icons/file-code.svg",
        _ => "icons/file.svg",
    }
}

fn is_git_file(lower: &str) -> bool {
    matches!(
        lower,
        ".gitignore"
            | ".gitattributes"
            | ".gitmodules"
            | ".gitkeep"
            | ".gitconfig"
            | ".mailmap"
            | "commit_editmsg"
            | "merge_msg"
            | "git-rebase-todo"
    )
}

fn is_angular_file(lower: &str) -> bool {
    matches!(
        lower,
        "angular.json" | ".angular-cli.json" | "ng-package.json"
    ) || [
        ".component.ts",
        ".component.html",
        ".component.css",
        ".component.scss",
        ".component.sass",
        ".service.ts",
        ".module.ts",
        ".directive.ts",
        ".pipe.ts",
        ".guard.ts",
        ".routes.ts",
        ".resolver.ts",
        ".interceptor.ts",
    ]
    .iter()
    .any(|suffix| lower.ends_with(suffix))
}

fn is_config_file(lower: &str) -> bool {
    matches!(
        lower,
        ".env"
            | ".editorconfig"
            | ".prettierrc"
            | ".prettierignore"
            | ".eslintrc"
            | ".eslintignore"
            | ".stylelintrc"
            | ".babelrc"
            | ".npmrc"
            | ".nvmrc"
            | ".yarnrc"
            | ".yarnrc.yml"
            | ".dockerignore"
            | "tsconfig.json"
            | "jsconfig.json"
            | "cargo.lock"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "pnpm-workspace.yaml"
            | "yarn.lock"
            | "rust-toolchain"
            | "rust-toolchain.toml"
            | "dockerfile"
            | "makefile"
    ) || lower.starts_with(".env.")
        || lower.starts_with(".eslintrc.")
        || lower.starts_with(".prettierrc.")
        || lower.starts_with(".stylelintrc.")
        || lower.starts_with(".babelrc.")
        || lower.starts_with("docker-compose.")
        || lower.starts_with("dockerfile.")
        || (lower.starts_with("tsconfig.") && lower.ends_with(".json"))
        || (lower.starts_with("jsconfig.") && lower.ends_with(".json"))
        || [
            "eslint.config.",
            "prettier.config.",
            "stylelint.config.",
            "vite.config.",
            "vitest.config.",
            "webpack.config.",
            "rollup.config.",
            "postcss.config.",
            "tailwind.config.",
            "next.config.",
            "nuxt.config.",
            "astro.config.",
            "svelte.config.",
            "babel.config.",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || matches!(
            lower.rsplit_once('.').map(|(_, ext)| ext),
            Some("ini" | "cfg" | "conf" | "properties")
        )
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
        assert_eq!(listed.len(), 39);

        for (path, _) in ICON_ENTRIES {
            let bytes = assets
                .load(path)
                .expect("asset load")
                .expect("icon must exist");
            let text = std::str::from_utf8(&bytes).expect("svg utf-8");
            assert!(text.contains("<svg"), "{path} missing <svg>");
            assert!(text.contains("viewBox="), "{path} missing viewBox");
            assert!(text.contains("currentColor"), "{path} missing currentColor");
            assert!(
                !text.contains("<text"),
                "{path} must use pure geometry without <text>"
            );
            assert!(
                !text.to_ascii_lowercase().contains("microsoft"),
                "{path} unexpected reference"
            );
        }
    }

    #[test]
    fn maps_web_git_config_media_folders_and_unknown_extensions() {
        assert_eq!(icon_for_folder(false), "icons/folder.svg");
        assert_eq!(icon_for_folder(true), "icons/folder-open.svg");

        assert_eq!(icon_for_filename("index.html"), "icons/file-html.svg");
        assert_eq!(icon_for_filename("styles.css"), "icons/file-css.svg");
        assert_eq!(icon_for_filename("theme.scss"), "icons/file-scss.svg");
        assert_eq!(icon_for_filename("app.js"), "icons/file-js.svg");
        assert_eq!(icon_for_filename("main.ts"), "icons/file-ts.svg");
        assert_eq!(icon_for_filename("App.jsx"), "icons/file-react.svg");
        assert_eq!(
            icon_for_filename("src/components/Button.tsx"),
            "icons/file-react.svg"
        );
        assert_eq!(icon_for_filename("angular.json"), "icons/file-angular.svg");
        assert_eq!(
            icon_for_filename("SRC/APP.COMPONENT.TS"),
            "icons/file-angular.svg"
        );
        assert_eq!(
            icon_for_filename("auth.service.ts"),
            "icons/file-angular.svg"
        );
        assert_eq!(icon_for_filename("script.py"), "icons/file-python.svg");
        assert_eq!(icon_for_filename("lib.rs"), "icons/file-rust.svg");
        assert_eq!(icon_for_filename("package.json"), "icons/file-json.svg");
        assert_eq!(icon_for_filename("README.md"), "icons/file-markdown.svg");
        assert_eq!(icon_for_filename("ci.yml"), "icons/file-yaml.svg");
        assert_eq!(icon_for_filename("Cargo.toml"), "icons/file-toml.svg");
        assert_eq!(icon_for_filename("logo.png"), "icons/file-image.svg");
        assert_eq!(icon_for_filename("nexo-mark.svg"), "icons/file-image.svg");
        assert_eq!(icon_for_filename("demo.mp4"), "icons/file-media.svg");
        assert_eq!(icon_for_filename("alert.wav"), "icons/file-media.svg");
        assert_eq!(icon_for_filename(".gitignore"), "icons/file-git.svg");
        assert_eq!(icon_for_filename(".ENV.LOCAL"), "icons/file-config.svg");
        assert_eq!(icon_for_filename("tsconfig.json"), "icons/file-config.svg");
        assert_eq!(icon_for_filename("vite.config.ts"), "icons/file-config.svg");
        assert_eq!(icon_for_filename("deploy.ps1"), "icons/file-code.svg");
        assert_eq!(icon_for_filename("unknown.customext"), "icons/file.svg");
        assert_eq!(icon_for_filename("LICENSE"), "icons/file.svg");

        let assets = NexoAssets;
        for sample in [
            "index.html",
            "styles.css",
            "theme.scss",
            "app.js",
            "main.ts",
            "App.jsx",
            "Button.tsx",
            "app.component.ts",
            "script.py",
            "lib.rs",
            "data.json",
            "README.md",
            "ci.yaml",
            "Cargo.toml",
            "logo.png",
            "demo.mp4",
            ".gitignore",
            "tsconfig.json",
            "unknown",
        ] {
            let path = icon_for_filename(sample);
            assert!(
                assets.load(path).unwrap().is_some(),
                "mapped asset {path} for {sample} must exist"
            );
        }
    }

    #[test]
    fn theme_icon_colors_meet_wcag_3_to_1_ui_contrast() {
        use crate::theme::{Theme, ThemeId, wcag_contrast_ratio};

        for id in ThemeId::ALL {
            let theme = Theme::builtin(id);
            let t = &theme.tokens;
            // Explorer & Quick Open row icons (`fg_secondary`, `accent_primary`) over `bg_surface` / `bg_elevated` / `bg_selection`
            assert!(
                wcag_contrast_ratio(t.fg_secondary, t.bg_surface) >= 3.0,
                "{:?}: fg_secondary on bg_surface",
                id
            );
            assert!(
                wcag_contrast_ratio(t.accent_primary, t.bg_surface) >= 3.0,
                "{:?}: accent_primary on bg_surface",
                id
            );
            assert!(
                wcag_contrast_ratio(t.fg_secondary, t.bg_elevated) >= 3.0,
                "{:?}: fg_secondary on bg_elevated",
                id
            );
            assert!(
                wcag_contrast_ratio(t.fg_muted, t.bg_subtle) >= 3.0,
                "{:?}: fg_muted on bg_subtle (inactive tab icon)",
                id
            );
        }
    }
}
