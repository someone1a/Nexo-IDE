//! Worker-side text search. Paths are relative to the opened workspace.

use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, TrySendError},
    },
    thread,
    time::Duration,
};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use nexo_contracts::ServiceError;
use regex::{Regex, RegexBuilder};

use crate::{EntryKind, WorkspaceFiles, read_text_with_limit};

const MAX_PATTERN: usize = 4096;
const MAX_EXCLUSIONS: usize = 64;
const MAX_ENTRIES: usize = 32_768;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 64 * MAX_FILE_BYTES;
const MAX_HITS: usize = 5000;
const RETRY: Duration = Duration::from_millis(8);

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum SearchError {
    InvalidPattern,
    InvalidExclusion,
    Cancelled,
    Workspace(ServiceError),
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct SearchHit {
    pub path: PathBuf,
    pub bytes: Range<usize>,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub struct SearchSummary {
    pub hits: usize,
    pub skipped: usize,
    pub truncated: bool,
}

pub struct SearchQuery {
    regex: Regex,
    excludes: GlobSet,
}

impl SearchQuery {
    pub fn compile(
        pattern: &str,
        regex: bool,
        case_sensitive: bool,
        excludes: &[&str],
    ) -> Result<Self, SearchError> {
        if pattern.is_empty() || pattern.len() > MAX_PATTERN {
            return Err(SearchError::InvalidPattern);
        }
        if excludes.len() > MAX_EXCLUSIONS || excludes.iter().any(|glob| glob.len() > MAX_PATTERN) {
            return Err(SearchError::InvalidExclusion);
        }
        let expression = if regex {
            pattern.to_owned()
        } else {
            regex::escape(pattern)
        };
        let regex = RegexBuilder::new(&expression)
            .case_insensitive(!case_sensitive)
            .multi_line(true)
            .crlf(true)
            .size_limit(512 * 1024)
            .dfa_size_limit(512 * 1024)
            .build()
            .map_err(|_| SearchError::InvalidPattern)?;
        let mut builder = GlobSetBuilder::new();
        for glob in excludes {
            builder.add(
                GlobBuilder::new(glob)
                    .literal_separator(true)
                    .case_insensitive(cfg!(windows))
                    .build()
                    .map_err(|_| SearchError::InvalidExclusion)?,
            );
        }
        let excludes = builder.build().map_err(|_| SearchError::InvalidExclusion)?;
        Ok(Self { regex, excludes })
    }

    /// Search a UTF-8 snapshot supplied by the caller. The caller owns its revision.
    pub fn local(
        &self,
        text: &str,
        cancelled: &AtomicBool,
        mut emit: impl FnMut(Range<usize>),
    ) -> Result<SearchSummary, SearchError> {
        search_matches(
            &self.regex,
            text,
            cancelled,
            |bytes| {
                emit(bytes);
                Ok(())
            },
            SearchSummary::default(),
        )
    }

    /// Run this operation on a worker. The bounded sender lets the consumer
    /// pace the producer; dropping its receiver also cancels the search.
    pub fn global(
        &self,
        workspace: &WorkspaceFiles,
        cancelled: &AtomicBool,
        sender: &SyncSender<SearchHit>,
    ) -> Result<SearchSummary, SearchError> {
        self.visit_global(workspace, cancelled, |path, bytes, _| {
            send(
                sender,
                cancelled,
                SearchHit {
                    path: path.to_owned(),
                    bytes,
                },
            )
        })
    }

    /// Visit matches with the exact bounded snapshot used to compute their ranges.
    pub fn visit_global(
        &self,
        workspace: &WorkspaceFiles,
        cancelled: &AtomicBool,
        mut emit: impl FnMut(&Path, Range<usize>, &str) -> Result<(), SearchError>,
    ) -> Result<SearchSummary, SearchError> {
        let mut pending = vec![(PathBuf::new(), EntryKind::Directory)];
        let mut visited = 0;
        let mut remaining_bytes = MAX_TOTAL_BYTES;
        let mut summary = SearchSummary::default();
        while let Some((path, kind)) = pending.pop() {
            check_cancelled(cancelled)?;
            if visited == MAX_ENTRIES || remaining_bytes == 0 || summary.truncated {
                summary.truncated = true;
                return Ok(summary);
            }
            visited += 1;
            if kind == EntryKind::Directory {
                let entries = match workspace.entries(&path) {
                    Ok(entries) => entries,
                    Err(error) if path.as_os_str().is_empty() => {
                        return Err(SearchError::Workspace(error));
                    }
                    Err(_) => {
                        summary.skipped += 1;
                        continue;
                    }
                };
                for entry in entries.into_iter().rev() {
                    let relative = path.join(entry.name);
                    if self.excluded(&relative) {
                        continue;
                    }
                    if pending.len() == MAX_ENTRIES {
                        summary.truncated = true;
                        return Ok(summary);
                    }
                    pending.push((relative, entry.kind));
                }
                continue;
            }
            if kind != EntryKind::File {
                summary.skipped += 1;
                continue;
            }
            let cap = remaining_bytes.min(MAX_FILE_BYTES);
            let text = match workspace
                .parent_and_name(&path)
                .and_then(|(dir, name)| read_text_with_limit(&dir, name, cap))
            {
                Ok(text) => text,
                Err(error) => {
                    if error == ServiceError::ResourceLimit && cap < MAX_FILE_BYTES {
                        summary.truncated = true;
                        return Ok(summary);
                    }
                    // Failed reads can consume the full allowance before returning.
                    remaining_bytes -= cap;
                    summary.skipped += 1;
                    continue;
                }
            };
            remaining_bytes -= text.len() as u64;
            summary = search_matches(
                &self.regex,
                &text,
                cancelled,
                |bytes| emit(&path, bytes, &text),
                summary,
            )?;
        }
        Ok(summary)
    }

    fn excluded(&self, path: &Path) -> bool {
        let default = [".git", "node_modules", "dist", ".angular", "coverage"];
        path.file_name().is_some_and(|name| {
            default.iter().any(|excluded| {
                if cfg!(windows) {
                    name.eq_ignore_ascii_case(excluded)
                } else {
                    name == *excluded
                }
            })
        }) || self.excludes.is_match(path)
    }
}

fn search_matches(
    regex: &Regex,
    text: &str,
    cancelled: &AtomicBool,
    mut emit: impl FnMut(Range<usize>) -> Result<(), SearchError>,
    mut summary: SearchSummary,
) -> Result<SearchSummary, SearchError> {
    check_cancelled(cancelled)?;
    if text.len() as u64 > MAX_FILE_BYTES {
        summary.truncated = true;
        return Ok(summary);
    }
    for hit in regex.find_iter(text) {
        check_cancelled(cancelled)?;
        if summary.hits == MAX_HITS {
            summary.truncated = true;
            return Ok(summary);
        }
        emit(hit.range())?;
        summary.hits += 1;
    }
    check_cancelled(cancelled)?;
    Ok(summary)
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), SearchError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(SearchError::Cancelled)
    } else {
        Ok(())
    }
}

fn send(
    sender: &SyncSender<SearchHit>,
    cancelled: &AtomicBool,
    mut hit: SearchHit,
) -> Result<(), SearchError> {
    loop {
        check_cancelled(cancelled)?;
        match sender.try_send(hit) {
            Ok(()) => return Ok(()),
            Err(TrySendError::Disconnected(_)) => return Err(SearchError::Cancelled),
            Err(TrySendError::Full(pending)) => {
                hit = pending;
                thread::park_timeout(RETRY);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::mpsc};

    #[test]
    fn angular_workspace_exclusions_and_unicode_byte_ranges() {
        let root = tempfile::tempdir().unwrap();
        for dir in ["src", "src/coverage", "node_modules", "generated"] {
            fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        let text = "á\r\nNexo";
        for path in [
            "src/app.ts",
            "src/app.html",
            "src/app.css",
            "src/coverage/no.ts",
            "node_modules/no.ts",
            "generated/no.ts",
        ] {
            fs::write(root.path().join(path), text).unwrap();
        }
        fs::write(root.path().join("src/data.bin"), b"Nexo\0").unwrap();
        let workspace = WorkspaceFiles::open(root.path()).unwrap();
        let query = SearchQuery::compile("^nexo$", true, false, &["generated/**"]).unwrap();
        let (tx, rx) = mpsc::sync_channel(8);
        let summary = query
            .global(&workspace, &AtomicBool::new(false), &tx)
            .unwrap();
        let matches: Vec<_> = rx.try_iter().collect();
        assert_eq!(summary.hits, 3);
        assert_eq!(summary.skipped, 1);
        assert!(matches.iter().all(|hit| &text[hit.bytes.clone()] == "Nexo"));
        assert_eq!(
            matches
                .iter()
                .map(|hit| hit.path.file_name().unwrap().to_str().unwrap())
                .collect::<Vec<_>>(),
            ["app.css", "app.html", "app.ts"]
        );
    }

    #[test]
    fn cancellation_releases_a_producer_with_a_full_channel() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("app.ts"), "todo todo todo").unwrap();
        let workspace = WorkspaceFiles::open(root.path()).unwrap();
        let query = SearchQuery::compile("todo", false, true, &[]).unwrap();
        let cancelled = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel(1);
        thread::scope(|scope| {
            let work = scope.spawn(|| query.global(&workspace, &cancelled, &tx));
            assert!(rx.recv_timeout(Duration::from_secs(2)).is_ok());
            cancelled.store(true, Ordering::Relaxed);
            assert_eq!(work.join().unwrap(), Err(SearchError::Cancelled));
        });
    }

    #[test]
    fn local_literal_caps_results_and_rejects_invalid_regex() {
        let query = SearchQuery::compile(".", false, true, &[]).unwrap();
        let text = ".".repeat(MAX_HITS + 1);
        let summary = query.local(&text, &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!(
            summary,
            SearchSummary {
                hits: MAX_HITS,
                skipped: 0,
                truncated: true
            }
        );
        assert!(matches!(
            SearchQuery::compile("[", true, true, &[]),
            Err(SearchError::InvalidPattern)
        ));
    }
}
