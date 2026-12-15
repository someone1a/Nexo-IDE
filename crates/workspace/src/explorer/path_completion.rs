use super::FileIndex;
use std::{
    collections::BTreeSet,
    path::{Component, Path},
};

const MAX_SUGGESTIONS: usize = 64;

/// The editor determines the literal's context from the active document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathContext {
    TypeScriptImport,
    JavaScriptImport,
    HtmlResource,
    CssResource,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PathSuggestion {
    /// Replace the full typed prefix. A trailing slash invites the next query.
    pub insert: String,
    pub is_directory: bool,
}

impl FileIndex {
    /// Query the bounded workspace index on a worker. Returned strings are
    /// suggestions, never authorization to open a file.
    pub fn complete_path(
        &self,
        document: &Path,
        prefix: &str,
        context: PathContext,
    ) -> Vec<PathSuggestion> {
        if prefix.len() > 4096
            || !(prefix.starts_with("./") || prefix.starts_with("../"))
            || !document
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Vec::new();
        }
        let Some(parent) = document.parent() else {
            return Vec::new();
        };
        let (base, filter) = prefix
            .rsplit_once('/')
            .expect("relative prefix contains slash");
        if !safe(filter) {
            return Vec::new();
        }
        let mut directory = parent.to_owned();
        for segment in base.split('/') {
            match segment {
                "." => {}
                ".." => {
                    if !directory.pop() {
                        return Vec::new();
                    }
                }
                name if !name.is_empty() && safe(name) => directory.push(name),
                _ => return Vec::new(),
            }
        }
        if !directory.as_os_str().is_empty() && !self.directories.contains(&directory) {
            return Vec::new();
        }

        let mut names = BTreeSet::new();
        let mut suggestions = Vec::new();
        let directories = self
            .directories
            .range(directory.clone()..)
            .map(|p| (p, true));
        let files = self
            .files
            .range(directory.clone()..)
            .map(|(p, _)| (p, false));
        for (path, is_directory) in directories
            .take_while(|(p, _)| p.starts_with(&directory))
            .chain(files.take_while(|(p, _)| p.starts_with(&directory)))
        {
            if path.parent() != Some(directory.as_path()) {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !safe(name)
                || !name
                    .as_bytes()
                    .get(..filter.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(filter.as_bytes()))
            {
                continue;
            }
            let value = if is_directory {
                format!("{base}/{name}/")
            } else {
                let Some(name) = import_name(path, name, filter, context) else {
                    continue;
                };
                format!("{base}/{name}")
            };
            if names.insert(value.clone()) {
                suggestions.push(PathSuggestion {
                    insert: value,
                    is_directory,
                });
                if suggestions.len() == MAX_SUGGESTIONS {
                    break;
                }
            }
        }
        suggestions
    }
}

fn safe(segment: &str) -> bool {
    !segment
        .chars()
        .any(|c| c.is_control() || matches!(c, '\\' | ':' | '"' | '\'' | '?' | '#' | '%'))
}

fn import_name<'a>(
    path: &'a Path,
    name: &'a str,
    filter: &str,
    context: PathContext,
) -> Option<&'a str> {
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match context {
        PathContext::HtmlResource | PathContext::CssResource => Some(name),
        PathContext::JavaScriptImport => {
            matches!(extension.as_str(), "js" | "jsx" | "mjs" | "cjs" | "json").then_some(name)
        }
        PathContext::TypeScriptImport => {
            if name.to_ascii_lowercase().ends_with(".d.ts") {
                return None;
            }
            match extension.as_str() {
                "ts" | "tsx" | "js" | "jsx" if !filter.contains('.') => path.file_stem()?.to_str(),
                "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs" | "json" => Some(name),
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorkspaceFiles;
    use std::{fs, sync::atomic::AtomicBool};

    #[test]
    fn suggestions_navigate_filter_and_respect_file_context() {
        let root = tempfile::tempdir().unwrap();
        for dir in [
            "src/views/download",
            "src/views/empty",
            "assets",
            "node_modules",
        ] {
            fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        for path in [
            "src/app.ts",
            "src/entry.js",
            "src/views/download/view.ts",
            "src/views/download/view.html",
            "src/views/download/view.css",
            "src/views/download/types.d.ts",
            "assets/logo.svg",
            "node_modules/vendor.js",
        ] {
            fs::write(root.path().join(path), "fixture").unwrap();
        }
        let index = WorkspaceFiles::open(root.path())
            .unwrap()
            .file_index(&AtomicBool::new(false))
            .unwrap();
        let suggest = |doc, prefix, context| {
            index
                .complete_path(Path::new(doc), prefix, context)
                .into_iter()
                .map(|entry| entry.insert)
                .collect::<Vec<_>>()
        };
        use PathContext::*;
        assert_eq!(
            suggest("src/app.ts", "./views/", TypeScriptImport),
            ["./views/download/", "./views/empty/"]
        );
        assert_eq!(
            suggest("src/app.ts", "./views/d", TypeScriptImport),
            ["./views/download/"]
        );
        assert_eq!(
            suggest("src/app.ts", "./views/download/v", TypeScriptImport),
            ["./views/download/view"]
        );
        assert_eq!(
            suggest("src/app.ts", "./views/download/view.t", TypeScriptImport),
            ["./views/download/view.ts"]
        );
        assert_eq!(
            suggest("src/app.ts", "./views/download/ty", TypeScriptImport),
            Vec::<String>::new()
        );
        assert_eq!(
            suggest("src/entry.js", "./ent", JavaScriptImport),
            ["./entry.js"]
        );
        assert_eq!(
            suggest(
                "src/views/download/view.html",
                "../../../assets/lo",
                HtmlResource
            ),
            ["../../../assets/logo.svg"]
        );
        assert_eq!(
            suggest(
                "src/views/download/view.css",
                "../../../assets/lo",
                CssResource
            ),
            ["../../../assets/logo.svg"]
        );
        assert!(suggest("src/app.ts", "../node_modules/", JavaScriptImport).is_empty());
        for prefix in [
            "../../",
            "./C:/",
            "./\\absolute",
            "/src/",
            "./views//",
            "package",
        ] {
            assert!(
                suggest("src/app.ts", prefix, TypeScriptImport).is_empty(),
                "{prefix}"
            );
        }
        assert!(suggest("../app.ts", "./", TypeScriptImport).is_empty());
    }
}
