//! Global and local search & replace engine, cancellable worker, and preview state (`A-021`).
//!
//! Integrates with `C-021` (`WorkspaceSearchBackend`) when available and falls back to bounded,
//! workspace-confined literal search over `WorkspaceBackend` (`entries` + `read`). Every hit carries
//! UTF-8 byte ranges (and snapshot `Revision` when sourced from an open document) so navigation
//! and replacements never splice stale or mid-codepoint offsets.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use nexo_contracts::{Revision, ServiceError, WorkspaceId};

use crate::explorer::{
    WorkspaceBackend, WorkspaceEntryKind, normalize_rel_display, path_is_inside_recovery,
};

pub const MAX_QUERY_BYTES: usize = 4096;
pub const MAX_EXCLUSIONS: usize = 64;
pub const MAX_ENTRIES: usize = 32_768;
pub const MAX_FILE_BYTES: usize = 1024 * 1024;
pub const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_HITS: usize = 5000;
pub const STREAM_CHANNEL_CAP: usize = 64;
pub const STREAM_BATCH_SIZE: usize = 32;
pub const EVENT_CHANNEL_CAP: usize = 16;

pub const DEFAULT_EXCLUDES: [&str; 5] = [".git", "node_modules", "dist", ".angular", "coverage"];

/// Request forwarded to a `WorkspaceSearchBackend` (`C-021`) or fallback workspace walker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GlobalSearchRequest {
    pub pattern: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub excludes: Vec<String>,
}

/// Raw hit produced by global disk traversal (`relative path + UTF-8 byte range`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GlobalSearchHit {
    pub path: PathBuf,
    pub bytes: Range<usize>,
    /// Exact disk snapshot from the production backend.
    pub snapshot: Option<Arc<str>>,
}

/// Final counters for a completed global search.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GlobalSearchSummary {
    pub hits: usize,
    pub skipped: usize,
    pub truncated: bool,
}

/// Errors surfaced by global search compilation or execution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GlobalSearchError {
    InvalidPattern(String),
    InvalidExclusion(String),
    Cancelled,
    BackendRequired(String),
    Workspace(ServiceError),
}

impl GlobalSearchError {
    pub fn describe(&self) -> String {
        match self {
            Self::InvalidPattern(msg) => format!("Patrón de búsqueda inválido: {msg}"),
            Self::InvalidExclusion(msg) => format!("Exclusión glob inválida: {msg}"),
            Self::Cancelled => "Búsqueda cancelada.".into(),
            Self::BackendRequired(msg) => msg.clone(),
            Self::Workspace(err) => crate::tabs::describe_service_error(err).to_string(),
        }
    }
}

/// Optional `C-021` global search boundary (`SearchQuery::global`) implemented by workspace backends.
pub trait WorkspaceSearchBackend: Send + Sync {
    fn search_global(
        &self,
        request: &GlobalSearchRequest,
        cancelled: &AtomicBool,
        sender: &mpsc::SyncSender<GlobalSearchHit>,
    ) -> Result<GlobalSearchSummary, GlobalSearchError>;
}

/// Snapshot of an open editor tab captured at search start so unsaved edits participate in search.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenDocumentSnapshot {
    pub path: PathBuf,
    pub revision: Revision,
    pub read_only: bool,
    pub text: String,
}

/// UI metadata about a currently open tab when building or applying replacements.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenTabSearchInfo {
    pub path: PathBuf,
    pub revision: Revision,
    pub is_dirty: bool,
    pub is_read_only: bool,
    pub is_blocked_by_explorer: bool,
}

/// Enriched match item rendered inside the Search sidebar and validated before navigation/replace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchMatchEntry {
    pub id: u64,
    pub path: PathBuf,
    pub display_path: String,
    pub bytes: Range<usize>,
    pub line: usize,
    pub col: usize,
    pub line_preview: String,
    pub line_match_range: Range<usize>,
    pub match_text: String,
    pub source_revision: Option<Revision>,
    pub from_open_buffer: bool,
    pub stale: bool,
    pub snapshot: Option<Arc<str>>,
}

/// Matches grouped by workspace-relative file path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileSearchGroup {
    pub path: PathBuf,
    pub display_path: String,
    pub collapsed: bool,
    pub hits: Vec<SearchMatchEntry>,
}

/// Streamed events sent by the cancellable search worker to the UI loop.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SearchWorkerEvent {
    Batch(Vec<SearchMatchEntry>),
    Finished(GlobalSearchSummary),
    Error(GlobalSearchError),
}

/// Preview entry for a single candidate replacement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplacePreviewItem {
    pub hit_id: u64,
    pub bytes: Range<usize>,
    pub line: usize,
    pub col: usize,
    pub match_text: String,
    pub replacement_text: String,
    pub before_line: String,
    pub after_line: String,
    pub source_revision: Option<Revision>,
    pub selected: bool,
}

/// Per-file preview bucket before applying global replacements.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileReplacePreview {
    pub path: PathBuf,
    pub display_path: String,
    pub from_open_buffer: bool,
    pub read_only: bool,
    pub blocked_by_explorer: bool,
    pub items: Vec<ReplacePreviewItem>,
    pub snapshot: Option<Arc<str>>,
}

/// Full preview plan across open tabs and disk files.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplacePreview {
    pub query: String,
    pub replacement: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub files: Vec<FileReplacePreview>,
}

impl ReplacePreview {
    pub fn total_items(&self) -> usize {
        self.files.iter().map(|f| f.items.len()).sum()
    }

    pub fn selected_count(&self) -> usize {
        self.files
            .iter()
            .filter(|f| f.is_editable())
            .flat_map(|f| f.items.iter())
            .filter(|item| item.selected)
            .count()
    }
}

impl FileReplacePreview {
    pub fn is_editable(&self) -> bool {
        !self.read_only && !self.blocked_by_explorer
    }
}

/// Outcome returned by background disk replacement execution.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DiskReplaceOutcome {
    pub applied_files: usize,
    pub applied_hits: usize,
    pub skipped_stale: usize,
    pub errors: Vec<String>,
}

/// Canonical exact-case forward-slash key for deduplicating equivalent relative path spellings
/// (e.g. `./src\A.ts` and `src/A.ts`) without conflating paths that differ only by case.
pub fn normalize_rel_key(path: &Path) -> String {
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            other => parts.push(other.as_os_str().to_string_lossy().into_owned()),
        }
    }
    if parts.is_empty() {
        normalize_rel_display(path)
    } else {
        parts.join("/")
    }
}

/// Validates that `bytes` is well-ordered, within bounds, on UTF-8 boundaries, and matches `expected`.
pub fn validate_utf8_hit(text: &str, bytes: &Range<usize>, expected: Option<&str>) -> bool {
    if bytes.start > bytes.end || bytes.end > text.len() {
        return false;
    }
    if !text.is_char_boundary(bytes.start) || !text.is_char_boundary(bytes.end) {
        return false;
    }
    if let Some(exp) = expected {
        return text.get(bytes.clone()) == Some(exp);
    }
    true
}

/// Parses comma/semicolon/newline-separated exclusion globs and enforces `MAX_EXCLUSIONS`.
pub fn parse_exclude_globs(raw: &str) -> Result<Vec<String>, GlobalSearchError> {
    let mut excludes = Vec::new();
    for piece in raw.split([',', ';', '\n', '\r']) {
        let trimmed = piece.trim();
        if trimmed.is_empty() {
            continue;
        }
        validate_glob_pattern(trimmed)?;
        excludes.push(trimmed.to_string());
        if excludes.len() > MAX_EXCLUSIONS {
            return Err(GlobalSearchError::InvalidExclusion(format!(
                "Máximo {MAX_EXCLUSIONS} patrones de exclusión."
            )));
        }
    }
    Ok(excludes)
}

fn validate_glob_pattern(pattern: &str) -> Result<(), GlobalSearchError> {
    let mut bracket_open = false;
    let mut escaped = false;
    for ch in pattern.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '[' if !bracket_open => bracket_open = true,
            ']' if bracket_open => bracket_open = false,
            ']' => {
                return Err(GlobalSearchError::InvalidExclusion(format!(
                    "Corchete sin abrir en '{pattern}'."
                )));
            }
            _ => {}
        }
    }
    if bracket_open {
        return Err(GlobalSearchError::InvalidExclusion(format!(
            "Corchete sin cerrar en '{pattern}'."
        )));
    }
    Ok(())
}

/// Simple glob matcher supporting `*`, `?`, `**`, and segment/basename matching.
pub fn glob_matches(pattern: &str, path: &str) -> bool {
    let pat = pattern.trim().replace('\\', "/");
    let pat = pat.trim_start_matches("./").trim_end_matches('/');
    if pat.is_empty() {
        return false;
    }
    let norm_path = path.replace('\\', "/");
    let target = norm_path.trim_start_matches("./");

    // A bare name without slashes matches any path segment or basename, matching typical ignore rules.
    if !pat.contains('/') {
        let segments: Vec<&str> = target.split('/').collect();
        if segments.iter().any(|seg| wildcard_match(pat, seg)) {
            return true;
        }
    }
    wildcard_match(pat, target)
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            // Collapse `**/` when matching across zero directory prefixes too, otherwise treat `*` as glob wildcard.
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Returns `true` if `rel` hits default workspace exclusions, `.nexo-save-*` dirs, or `user_excludes`.
pub fn is_excluded_path(rel: &Path, user_excludes: &[String]) -> bool {
    if path_is_inside_recovery(rel) {
        return true;
    }
    let rel_unix = normalize_rel_display(rel);
    for seg in rel_unix.split('/') {
        if DEFAULT_EXCLUDES
            .iter()
            .any(|def| seg.eq_ignore_ascii_case(def))
        {
            return true;
        }
    }
    user_excludes.iter().any(|pat| glob_matches(pat, &rel_unix))
}

/// Finds non-overlapping UTF-8 byte ranges for `needle` in `text`, checking `cancelled` regularly.
pub fn find_literal_byte_ranges(
    text: &str,
    needle: &str,
    case_sensitive: bool,
    max_hits: usize,
    cancelled: &AtomicBool,
) -> Result<Vec<Range<usize>>, GlobalSearchError> {
    if needle.is_empty() {
        return Err(GlobalSearchError::InvalidPattern(
            "La consulta está vacía.".into(),
        ));
    }
    if needle.len() > MAX_QUERY_BYTES {
        return Err(GlobalSearchError::InvalidPattern(format!(
            "El patrón supera {MAX_QUERY_BYTES} bytes."
        )));
    }
    if max_hits == 0 {
        return Ok(Vec::new());
    }
    if cancelled.load(Ordering::Relaxed) {
        return Err(GlobalSearchError::Cancelled);
    }

    let mut out = Vec::new();
    if case_sensitive {
        for (idx, matched) in text.match_indices(needle) {
            if cancelled.load(Ordering::Relaxed) {
                return Err(GlobalSearchError::Cancelled);
            }
            out.push(idx..idx + matched.len());
            if out.len() >= max_hits {
                break;
            }
        }
        return Ok(out);
    }

    // Fast path for ASCII needles: byte scan guarantees UTF-8 boundaries because multi-byte
    // sequences never contain ASCII continuation bytes (`< 0x80`).
    if needle.is_ascii() {
        let hay = text.as_bytes();
        let ndl = needle.as_bytes();
        if ndl.len() > hay.len() {
            return Ok(out);
        }
        let mut i = 0usize;
        let last = hay.len() - ndl.len();
        while i <= last {
            if (i & 0x3FF) == 0 && cancelled.load(Ordering::Relaxed) {
                return Err(GlobalSearchError::Cancelled);
            }
            if hay[i..i + ndl.len()].eq_ignore_ascii_case(ndl) {
                debug_assert!(text.is_char_boundary(i));
                debug_assert!(text.is_char_boundary(i + ndl.len()));
                out.push(i..i + ndl.len());
                if out.len() >= max_hits {
                    break;
                }
                i += ndl.len();
            } else {
                i += 1;
            }
        }
        return Ok(out);
    }

    // Unicode-aware case-insensitive matching preserving original UTF-8 byte indices.
    let needle_lower: Vec<char> = needle.chars().flat_map(|c| c.to_lowercase()).collect();
    if needle_lower.is_empty() {
        return Ok(out);
    }
    let text_chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut start_ci = 0usize;
    while start_ci < text_chars.len() {
        if (start_ci & 0xFF) == 0 && cancelled.load(Ordering::Relaxed) {
            return Err(GlobalSearchError::Cancelled);
        }
        if let Some(end_byte) = match_unicode_lower_at(text, &text_chars, start_ci, &needle_lower) {
            let start_byte = text_chars[start_ci].0;
            out.push(start_byte..end_byte);
            if out.len() >= max_hits {
                break;
            }
            // Advance past matched slice.
            while start_ci < text_chars.len() && text_chars[start_ci].0 < end_byte {
                start_ci += 1;
            }
        } else {
            start_ci += 1;
        }
    }
    Ok(out)
}

fn match_unicode_lower_at(
    text: &str,
    text_chars: &[(usize, char)],
    start_ci: usize,
    needle_lower: &[char],
) -> Option<usize> {
    let mut ni = 0usize;
    let mut ci = start_ci;
    while ni < needle_lower.len() {
        let &(_, ch) = text_chars.get(ci)?;
        let mut matched_any = false;
        for lc in ch.to_lowercase() {
            if ni >= needle_lower.len() || lc != needle_lower[ni] {
                return None;
            }
            ni += 1;
            matched_any = true;
        }
        if !matched_any {
            return None;
        }
        ci += 1;
    }
    let end_byte = text_chars
        .get(ci)
        .map(|&(idx, _)| idx)
        .unwrap_or(text.len());
    Some(end_byte)
}

/// Computes 1-based `(line, col)`, bounded single-line `preview`, and match byte range inside `preview`.
pub fn extract_line_snippet(
    text: &str,
    bytes: &Range<usize>,
) -> (usize, usize, String, Range<usize>) {
    if !validate_utf8_hit(text, bytes, None) {
        return (1, 1, String::new(), 0..0);
    }
    let prefix = &text[..bytes.start];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let col = text[line_start..bytes.start].chars().count() + 1;

    let raw_line_end = text[bytes.start..]
        .find('\n')
        .map(|off| bytes.start + off)
        .unwrap_or(text.len());
    let mut line_end = raw_line_end;
    if line_end > line_start && text.as_bytes()[line_end - 1] == b'\r' {
        line_end -= 1;
    }

    // Clamp snippet window around the hit so minified lines remain fast and readable.
    let match_start = bytes.start.clamp(line_start, line_end);
    let match_end = bytes.end.clamp(match_start, line_end);
    let mut win_start = line_start;
    let mut win_end = line_end;
    const MAX_PREVIEW_BYTES: usize = 220;
    if win_end - win_start > MAX_PREVIEW_BYTES {
        win_start = floor_char_boundary(text, match_start.saturating_sub(60)).max(line_start);
        win_end = ceil_char_boundary(text, (match_end + 120).min(line_end)).min(line_end);
    }
    let snippet_raw = &text[win_start..win_end];
    let prefix_dots = if win_start > line_start { "…" } else { "" };
    let suffix_dots = if win_end < line_end { "…" } else { "" };

    // Replace embedded newlines/tabs in multi-line regex matches with spaces so preview stays 1 line.
    let mut preview =
        String::with_capacity(snippet_raw.len() + prefix_dots.len() + suffix_dots.len());
    preview.push_str(prefix_dots);
    let local_match_start = match_start - win_start;
    let local_match_end = match_end - win_start;
    let mut preview_match_start = preview.len();
    let mut preview_match_end = preview.len();
    for (rel_idx, ch) in snippet_raw.char_indices() {
        if rel_idx == local_match_start {
            preview_match_start = preview.len();
        }
        match ch {
            '\r' | '\n' | '\t' => preview.push(' '),
            other => preview.push(other),
        }
        let next_rel = rel_idx + ch.len_utf8();
        if next_rel == local_match_end {
            preview_match_end = preview.len();
        }
    }
    if local_match_start >= snippet_raw.len() {
        preview_match_start = preview.len();
    }
    if local_match_end >= snippet_raw.len() {
        preview_match_end = preview.len();
    }
    preview.push_str(suffix_dots);
    if preview_match_end < preview_match_start {
        preview_match_end = preview_match_start;
    }

    (line, col, preview, preview_match_start..preview_match_end)
}

fn floor_char_boundary(text: &str, mut idx: usize) -> usize {
    idx = idx.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(text: &str, mut idx: usize) -> usize {
    idx = idx.min(text.len());
    while idx < text.len() && !text.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

/// Sends `hit` through a bounded `SyncSender` while continuously polling `cancelled`.
pub fn send_hit_cancellable(
    sender: &mpsc::SyncSender<GlobalSearchHit>,
    mut hit: GlobalSearchHit,
    cancelled: &AtomicBool,
) -> Result<(), GlobalSearchError> {
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(GlobalSearchError::Cancelled);
        }
        match sender.try_send(hit) {
            Ok(()) => return Ok(()),
            Err(mpsc::TrySendError::Full(returned)) => {
                hit = returned;
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                return Err(GlobalSearchError::Cancelled);
            }
        }
    }
}

/// Pure literal fallback traversal over `WorkspaceBackend` (`entries` + `read`) using `C-021` bounds.
pub fn fallback_search_global(
    backend: &dyn WorkspaceBackend,
    request: &GlobalSearchRequest,
    cancelled: &AtomicBool,
    sender: &mpsc::SyncSender<GlobalSearchHit>,
    skip_paths_keys: &HashSet<String>,
    initial_hits: usize,
) -> Result<GlobalSearchSummary, GlobalSearchError> {
    if request.regex {
        return Err(GlobalSearchError::BackendRequired(
            "La búsqueda con regex requiere WorkspaceSearchBackend (C-021).".into(),
        ));
    }
    if request.pattern.is_empty() {
        return Err(GlobalSearchError::InvalidPattern(
            "La consulta está vacía.".into(),
        ));
    }
    if request.pattern.len() > MAX_QUERY_BYTES {
        return Err(GlobalSearchError::InvalidPattern(format!(
            "El patrón supera {MAX_QUERY_BYTES} bytes."
        )));
    }
    if request.excludes.len() > MAX_EXCLUSIONS {
        return Err(GlobalSearchError::InvalidExclusion(format!(
            "Máximo {MAX_EXCLUSIONS} exclusiones."
        )));
    }
    for pat in &request.excludes {
        validate_glob_pattern(pat)?;
    }

    let mut summary = GlobalSearchSummary {
        hits: initial_hits,
        skipped: 0,
        truncated: initial_hits >= MAX_HITS,
    };
    if summary.truncated {
        return Ok(summary);
    }

    let mut queue = VecDeque::new();
    queue.push_back(PathBuf::new());
    let mut visited_entries = 0usize;
    let mut total_bytes = 0usize;

    while let Some(dir) = queue.pop_front() {
        if cancelled.load(Ordering::Relaxed) {
            return Err(GlobalSearchError::Cancelled);
        }
        let entries = match backend.entries(&dir) {
            Ok(list) => list,
            Err(ServiceError::Cancelled) => return Err(GlobalSearchError::Cancelled),
            Err(_) => {
                summary.skipped += 1;
                continue;
            }
        };

        for entry in entries {
            if cancelled.load(Ordering::Relaxed) {
                return Err(GlobalSearchError::Cancelled);
            }
            visited_entries += 1;
            if visited_entries > MAX_ENTRIES {
                summary.truncated = true;
                return Ok(summary);
            }
            let rel = if dir.as_os_str().is_empty() {
                PathBuf::from(&entry.name)
            } else {
                dir.join(&entry.name)
            };
            if is_excluded_path(&rel, &request.excludes) {
                continue;
            }
            match entry.kind {
                WorkspaceEntryKind::Directory => {
                    queue.push_back(rel);
                }
                WorkspaceEntryKind::File => {
                    let key = normalize_rel_key(&rel);
                    if skip_paths_keys.contains(&key) {
                        continue;
                    }
                    if total_bytes >= MAX_TOTAL_BYTES {
                        summary.truncated = true;
                        return Ok(summary);
                    }
                    let opened = match backend.read(&rel) {
                        Ok(file) => file,
                        Err(_) => {
                            total_bytes = total_bytes.saturating_add(MAX_FILE_BYTES);
                            summary.skipped += 1;
                            continue;
                        }
                    };
                    if opened.text.len() > MAX_FILE_BYTES
                        || total_bytes.saturating_add(opened.text.len()) > MAX_TOTAL_BYTES
                    {
                        summary.skipped += 1;
                        summary.truncated = true;
                        continue;
                    }
                    total_bytes += opened.text.len();

                    let remaining = MAX_HITS.saturating_sub(summary.hits);
                    if remaining == 0 {
                        summary.truncated = true;
                        return Ok(summary);
                    }
                    let ranges = find_literal_byte_ranges(
                        &opened.text,
                        &request.pattern,
                        request.case_sensitive,
                        remaining,
                        cancelled,
                    )?;
                    for bytes in ranges {
                        send_hit_cancellable(
                            sender,
                            GlobalSearchHit {
                                path: opened.relative_path.clone(),
                                bytes,
                                snapshot: None,
                            },
                            cancelled,
                        )?;
                        summary.hits += 1;
                        if summary.hits >= MAX_HITS {
                            summary.truncated = true;
                            return Ok(summary);
                        }
                    }
                }
                WorkspaceEntryKind::Symlink | WorkspaceEntryKind::Other => {
                    summary.skipped += 1;
                }
            }
        }
    }

    Ok(summary)
}

/// Runs global search worker, combining open snapshots with `WorkspaceSearchBackend` (or fallback).
pub fn run_search_worker(
    backend: Arc<dyn WorkspaceBackend>,
    request: GlobalSearchRequest,
    open_docs: Vec<OpenDocumentSnapshot>,
    cancelled: Arc<AtomicBool>,
    event_tx: mpsc::SyncSender<SearchWorkerEvent>,
) {
    if let Err(err) = validate_request(&request) {
        let _ = send_event_cancellable(&event_tx, SearchWorkerEvent::Error(err), &cancelled);
        return;
    }

    let mut next_hit_id = 1u64;
    let mut batch = Vec::with_capacity(STREAM_BATCH_SIZE);
    let mut total_hits = 0usize;
    let mut truncated = false;
    let mut open_keys = HashSet::new();
    let mut open_map: BTreeMap<String, OpenDocumentSnapshot> = BTreeMap::new();

    for doc in open_docs {
        if cancelled.load(Ordering::Acquire) {
            return;
        }
        let key = normalize_rel_key(&doc.path);
        open_keys.insert(key.clone());
        open_map.insert(key, doc);
    }

    // For literal queries, open buffers are searched directly so dirty/uncommitted edits match
    // accurately with snapshot `Revision` preserved.
    if !request.regex {
        for doc in open_map.values() {
            if is_excluded_path(&doc.path, &request.excludes) {
                continue;
            }
            if doc.text.len() > MAX_FILE_BYTES {
                continue;
            }
            let remaining = MAX_HITS.saturating_sub(total_hits);
            if remaining == 0 {
                truncated = true;
                break;
            }
            match find_literal_byte_ranges(
                &doc.text,
                &request.pattern,
                request.case_sensitive,
                remaining,
                &cancelled,
            ) {
                Ok(ranges) => {
                    for bytes in ranges {
                        let Some(entry) = build_match_entry(
                            next_hit_id,
                            &doc.path,
                            &doc.text,
                            bytes,
                            Some(doc.revision),
                            true,
                        ) else {
                            continue;
                        };
                        next_hit_id += 1;
                        total_hits += 1;
                        batch.push(entry);
                        if batch.len() >= STREAM_BATCH_SIZE {
                            let flushed = std::mem::replace(
                                &mut batch,
                                Vec::with_capacity(STREAM_BATCH_SIZE),
                            );
                            if !send_event_cancellable(
                                &event_tx,
                                SearchWorkerEvent::Batch(flushed),
                                &cancelled,
                            ) {
                                return;
                            }
                        }
                        if total_hits >= MAX_HITS {
                            truncated = true;
                            break;
                        }
                    }
                }
                Err(GlobalSearchError::Cancelled) => return,
                Err(err) => {
                    let _ = send_event_cancellable(
                        &event_tx,
                        SearchWorkerEvent::Error(err),
                        &cancelled,
                    );
                    return;
                }
            }
            if truncated {
                break;
            }
        }
    }

    if !batch.is_empty()
        && !send_event_cancellable(
            &event_tx,
            SearchWorkerEvent::Batch(std::mem::take(&mut batch)),
            &cancelled,
        )
    {
        return;
    }

    if truncated {
        let _ = send_event_cancellable(
            &event_tx,
            SearchWorkerEvent::Finished(GlobalSearchSummary {
                hits: total_hits,
                skipped: 0,
                truncated: true,
            }),
            &cancelled,
        );
        return;
    }

    if request.regex && backend.search_backend().is_none() {
        let _ = send_event_cancellable(
            &event_tx,
            SearchWorkerEvent::Error(GlobalSearchError::BackendRequired(
                "La búsqueda regex requiere conectar WorkspaceSearchBackend (C-021).".into(),
            )),
            &cancelled,
        );
        return;
    }

    let (hit_tx, hit_rx) = mpsc::sync_channel::<GlobalSearchHit>(STREAM_CHANNEL_CAP);
    let prod_backend = Arc::clone(&backend);
    let prod_req = request.clone();
    let prod_cancel = Arc::clone(&cancelled);
    let prod_open_keys = open_keys.clone();
    let initial_hits = total_hits;

    let producer = std::thread::Builder::new()
        .name("nexo-search-producer".into())
        .spawn(move || -> Result<GlobalSearchSummary, GlobalSearchError> {
            if prod_req.regex
                && let Some(search_backend) = prod_backend.search_backend()
            {
                search_backend.search_global(&prod_req, &prod_cancel, &hit_tx)
            } else {
                fallback_search_global(
                    prod_backend.as_ref(),
                    &prod_req,
                    &prod_cancel,
                    &hit_tx,
                    &prod_open_keys,
                    initial_hits,
                )
            }
        });

    let producer_handle = match producer {
        Ok(h) => h,
        Err(err) => {
            let _ = send_event_cancellable(
                &event_tx,
                SearchWorkerEvent::Error(GlobalSearchError::Workspace(ServiceError::Io(
                    err.kind(),
                ))),
                &cancelled,
            );
            return;
        }
    };

    let mut cached_disk_file: Option<(String, String)> = None;
    let mut disk_hits_accepted = 0usize;
    let mut skipped_on_read = 0usize;

    for hit in hit_rx {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let key = normalize_rel_key(&hit.path);
        // For literal searches, open buffers were already scanned cleanly with snapshot revisions.
        if !request.regex && open_keys.contains(&key) {
            continue;
        }
        if total_hits + disk_hits_accepted >= MAX_HITS {
            truncated = true;
            cancelled.store(true, Ordering::Release);
            break;
        }

        // Read disk snapshot (cached per exact path) so we never project stale disk ranges
        // onto a modified open tab buffer solely by UTF-8 boundary coincidence.
        let need_read = hit.snapshot.is_none()
            && cached_disk_file
                .as_ref()
                .is_none_or(|(cached_key, _)| cached_key != &key);
        if need_read {
            match backend.read(&hit.path) {
                Ok(opened) => {
                    cached_disk_file = Some((key.clone(), opened.text));
                }
                Err(_) => {
                    cached_disk_file = None;
                    skipped_on_read += 1;
                    continue;
                }
            }
        }
        let Some(disk_text) = hit
            .snapshot
            .as_deref()
            .or_else(|| cached_disk_file.as_ref().map(|(_, text)| text.as_str()))
        else {
            skipped_on_read += 1;
            continue;
        };
        let entry = if let Some(open_doc) = open_map.get(&key) {
            if open_doc.text == disk_text && validate_utf8_hit(&open_doc.text, &hit.bytes, None) {
                build_match_entry(
                    next_hit_id,
                    &open_doc.path,
                    &open_doc.text,
                    hit.bytes,
                    Some(open_doc.revision),
                    true,
                )
            } else {
                None
            }
        } else {
            build_match_entry(next_hit_id, &hit.path, disk_text, hit.bytes, None, false)
        };

        let Some(mut entry) = entry else {
            skipped_on_read += 1;
            continue;
        };
        entry.snapshot = hit.snapshot;
        next_hit_id += 1;
        disk_hits_accepted += 1;
        batch.push(entry);
        if batch.len() >= STREAM_BATCH_SIZE {
            let flushed = std::mem::replace(&mut batch, Vec::with_capacity(STREAM_BATCH_SIZE));
            if !send_event_cancellable(&event_tx, SearchWorkerEvent::Batch(flushed), &cancelled) {
                break;
            }
        }
    }

    if !cancelled.load(Ordering::Acquire) && !batch.is_empty() {
        let _ = send_event_cancellable(&event_tx, SearchWorkerEvent::Batch(batch), &cancelled);
    }

    let producer_res = producer_handle
        .join()
        .unwrap_or(Err(GlobalSearchError::Cancelled));

    if cancelled.load(Ordering::Acquire) && !truncated {
        return;
    }

    match producer_res {
        Ok(mut summary) => {
            summary.hits = total_hits + disk_hits_accepted;
            summary.skipped += skipped_on_read;
            summary.truncated = summary.truncated || truncated || summary.hits >= MAX_HITS;
            let _ =
                send_event_cancellable(&event_tx, SearchWorkerEvent::Finished(summary), &cancelled);
        }
        Err(GlobalSearchError::Cancelled) if truncated => {
            let _ = send_event_cancellable(
                &event_tx,
                SearchWorkerEvent::Finished(GlobalSearchSummary {
                    hits: total_hits + disk_hits_accepted,
                    skipped: skipped_on_read,
                    truncated: true,
                }),
                &cancelled,
            );
        }
        Err(GlobalSearchError::Cancelled) => {}
        Err(err) => {
            let _ = send_event_cancellable(&event_tx, SearchWorkerEvent::Error(err), &cancelled);
        }
    }
}

fn validate_request(request: &GlobalSearchRequest) -> Result<(), GlobalSearchError> {
    if request.pattern.is_empty() {
        return Err(GlobalSearchError::InvalidPattern(
            "La consulta está vacía.".into(),
        ));
    }
    if request.pattern.len() > MAX_QUERY_BYTES {
        return Err(GlobalSearchError::InvalidPattern(format!(
            "El patrón supera {MAX_QUERY_BYTES} bytes."
        )));
    }
    if request.excludes.len() > MAX_EXCLUSIONS {
        return Err(GlobalSearchError::InvalidExclusion(format!(
            "Máximo {MAX_EXCLUSIONS} patrones de exclusión."
        )));
    }
    for pat in &request.excludes {
        validate_glob_pattern(pat)?;
    }
    Ok(())
}

fn send_event_cancellable(
    tx: &mpsc::SyncSender<SearchWorkerEvent>,
    mut event: SearchWorkerEvent,
    cancelled: &AtomicBool,
) -> bool {
    loop {
        if cancelled.load(Ordering::Acquire) {
            return false;
        }
        match tx.try_send(event) {
            Ok(()) => return true,
            Err(mpsc::TrySendError::Full(returned)) => {
                event = returned;
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(mpsc::TrySendError::Disconnected(_)) => return false,
        }
    }
}

fn build_match_entry(
    id: u64,
    path: &Path,
    text: &str,
    bytes: Range<usize>,
    source_revision: Option<Revision>,
    from_open_buffer: bool,
) -> Option<SearchMatchEntry> {
    if !validate_utf8_hit(text, &bytes, None) {
        return None;
    }
    let match_text = text.get(bytes.clone())?.to_string();
    let (line, col, line_preview, line_match_range) = extract_line_snippet(text, &bytes);
    Some(SearchMatchEntry {
        id,
        path: path.to_path_buf(),
        display_path: normalize_rel_display(path),
        bytes,
        line,
        col,
        line_preview,
        line_match_range,
        match_text,
        source_revision,
        from_open_buffer,
        stale: false,
        snapshot: None,
    })
}

/// Validates and applies non-overlapping replacements against `source` from highest offset to lowest.
pub fn compute_text_replacements(
    source: &str,
    edits: &[(Range<usize>, &str, &str)],
) -> Result<String, ServiceError> {
    for (range, expected_match, _) in edits {
        if !validate_utf8_hit(source, range, Some(expected_match)) {
            return Err(ServiceError::ExternalModification);
        }
    }
    let mut ordered: Vec<(Range<usize>, &str)> = edits
        .iter()
        .map(|(range, _, rep)| (range.clone(), *rep))
        .collect();
    ordered.sort_by(|(a, _), (b, _)| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));
    for pair in ordered.windows(2) {
        if pair[0].0.end > pair[1].0.start {
            return Err(ServiceError::InvalidRange);
        }
    }

    let mut out = source.to_string();
    for (range, rep) in ordered.into_iter().rev() {
        out.replace_range(range, rep);
    }
    Ok(out)
}

/// Executes selected replacements for non-open disk files on a worker thread via `WorkspaceBackend`.
pub fn apply_disk_replacements(
    backend: &dyn WorkspaceBackend,
    files: &[FileReplacePreview],
) -> DiskReplaceOutcome {
    let mut outcome = DiskReplaceOutcome::default();
    for file in files {
        if file.from_open_buffer || !file.is_editable() {
            continue;
        }
        let selected: Vec<&ReplacePreviewItem> = file
            .items
            .iter()
            .filter(|item| item.selected && item.source_revision.is_none())
            .collect();
        if selected.is_empty() {
            continue;
        }
        let opened = match backend.read(&file.path) {
            Ok(doc) => doc,
            Err(err) => {
                outcome.skipped_stale += selected.len();
                outcome.errors.push(format!(
                    "{}: {}",
                    file.display_path,
                    crate::tabs::describe_service_error(&err)
                ));
                continue;
            }
        };
        if file
            .snapshot
            .as_deref()
            .is_some_and(|text| text != opened.text)
        {
            outcome.skipped_stale += selected.len();
            outcome.errors.push(format!(
                "{}: cambió la instantánea del archivo; vuelve a buscar.",
                file.display_path,
            ));
            continue;
        }
        let edits: Vec<(Range<usize>, &str, &str)> = selected
            .iter()
            .map(|item| {
                (
                    item.bytes.clone(),
                    item.match_text.as_str(),
                    item.replacement_text.as_str(),
                )
            })
            .collect();
        let next_text = match compute_text_replacements(&opened.text, &edits) {
            Ok(txt) => txt,
            Err(_) => {
                outcome.skipped_stale += selected.len();
                outcome.errors.push(format!(
                    "{}: el contenido cambió en disco y los rangos UTF-8 quedaron obsoletos.",
                    file.display_path
                ));
                continue;
            }
        };
        match backend.save(&file.path, &opened.text, next_text) {
            Ok(_) => {
                outcome.applied_files += 1;
                outcome.applied_hits += selected.len();
            }
            Err(failure) => {
                outcome.skipped_stale += selected.len();
                outcome.errors.push(format!(
                    "{}: {}",
                    file.display_path,
                    crate::tabs::describe_service_error(&failure.cause)
                ));
            }
        }
    }
    outcome
}

/// Pure UI state machine for Global Search & Replace inside `NexoShellView`.
#[derive(Debug, Default)]
pub struct SearchState {
    pub query: String,
    pub replace_text: String,
    pub exclude_text: String,
    pub case_sensitive: bool,
    pub regex: bool,
    pub active_seq: u64,
    pub workspace: Option<(WorkspaceId, u64)>,
    pub is_searching: bool,
    pub groups: Vec<FileSearchGroup>,
    pub group_index: BTreeMap<String, usize>,
    pub total_hits: usize,
    pub skipped: usize,
    pub truncated: bool,
    pub error: Option<String>,
    pub preview: Option<ReplacePreview>,
    pub last_report: Option<String>,
    active_cancel: Option<Arc<AtomicBool>>,
}

impl SearchState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel_active(&mut self) {
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.is_searching = false;
    }

    pub fn reset_for_workspace(&mut self, workspace: Option<(WorkspaceId, u64)>) {
        self.cancel_active();
        self.active_seq = self.active_seq.wrapping_add(1);
        self.workspace = workspace;
        self.groups.clear();
        self.group_index.clear();
        self.total_hits = 0;
        self.skipped = 0;
        self.truncated = false;
        self.error = None;
        self.preview = None;
        self.last_report = None;
    }

    pub fn begin_search(
        &mut self,
        workspace: (WorkspaceId, u64),
        query: String,
        exclude_text: String,
        case_sensitive: bool,
        regex: bool,
    ) -> (u64, Arc<AtomicBool>) {
        self.cancel_active();
        self.active_seq = self.active_seq.wrapping_add(1);
        self.workspace = Some(workspace);
        self.query = query;
        self.exclude_text = exclude_text;
        self.case_sensitive = case_sensitive;
        self.regex = regex;
        self.is_searching = true;
        self.groups.clear();
        self.group_index.clear();
        self.total_hits = 0;
        self.skipped = 0;
        self.truncated = false;
        self.error = None;
        self.preview = None;
        self.last_report = None;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(Arc::clone(&cancel));
        (self.active_seq, cancel)
    }

    pub fn accept_batch(
        &mut self,
        expected_ws: (WorkspaceId, u64),
        seq: u64,
        items: Vec<SearchMatchEntry>,
    ) -> bool {
        if seq != self.active_seq || self.workspace != Some(expected_ws) {
            return false;
        }
        for item in items {
            let key = normalize_rel_key(&item.path);
            let group_idx = if let Some(&idx) = self.group_index.get(&key) {
                idx
            } else {
                let idx = self.groups.len();
                self.group_index.insert(key, idx);
                self.groups.push(FileSearchGroup {
                    path: item.path.clone(),
                    display_path: item.display_path.clone(),
                    collapsed: false,
                    hits: Vec::new(),
                });
                idx
            };
            self.groups[group_idx].hits.push(item);
            self.total_hits += 1;
        }
        true
    }

    pub fn finish_search(
        &mut self,
        expected_ws: (WorkspaceId, u64),
        seq: u64,
        summary: GlobalSearchSummary,
    ) -> bool {
        if seq != self.active_seq || self.workspace != Some(expected_ws) {
            return false;
        }
        self.is_searching = false;
        self.active_cancel = None;
        self.skipped = summary.skipped;
        self.truncated = summary.truncated;
        true
    }

    pub fn fail_search(
        &mut self,
        expected_ws: (WorkspaceId, u64),
        seq: u64,
        error: GlobalSearchError,
    ) -> bool {
        if seq != self.active_seq || self.workspace != Some(expected_ws) {
            return false;
        }
        self.is_searching = false;
        self.active_cancel = None;
        self.error = Some(error.describe());
        true
    }

    pub fn toggle_group_collapsed(&mut self, group_idx: usize) {
        if let Some(group) = self.groups.get_mut(group_idx) {
            group.collapsed = !group.collapsed;
        }
    }

    pub fn mark_hit_stale(&mut self, hit_id: u64) {
        for group in &mut self.groups {
            for hit in &mut group.hits {
                if hit.id == hit_id {
                    hit.stale = true;
                    return;
                }
            }
        }
    }

    /// Generates a deterministic replacement preview across all current search groups.
    pub fn build_preview(
        &mut self,
        replacement: String,
        describe_open: impl Fn(&Path) -> Option<OpenTabSearchInfo>,
    ) -> Result<&ReplacePreview, String> {
        if self.is_searching {
            return Err("Espera a que finalice o cancela la búsqueda en curso.".into());
        }
        if self.groups.is_empty() {
            return Err("No hay coincidencias vigentes para previsualizar.".into());
        }
        self.replace_text = replacement.clone();
        let mut files = Vec::new();
        for group in &self.groups {
            let open_info = describe_open(&group.path);
            let read_only = open_info.as_ref().is_some_and(|o| o.is_read_only);
            let blocked = open_info.as_ref().is_some_and(|o| o.is_blocked_by_explorer);
            let from_open_buffer = open_info.is_some();

            let mut items = Vec::new();
            let mut snapshot = None;
            for hit in &group.hits {
                if hit.stale {
                    continue;
                }
                if hit.from_open_buffer {
                    let Some(info) = &open_info else {
                        continue;
                    };
                    if hit.source_revision != Some(info.revision) {
                        continue;
                    }
                } else if let Some(info) = &open_info
                    && info.is_dirty
                {
                    continue;
                }
                if snapshot.is_none() {
                    snapshot = hit.snapshot.clone();
                }
                let after_line = build_preview_after_line(
                    &hit.line_preview,
                    &hit.line_match_range,
                    &replacement,
                );
                items.push(ReplacePreviewItem {
                    hit_id: hit.id,
                    bytes: hit.bytes.clone(),
                    line: hit.line,
                    col: hit.col,
                    match_text: hit.match_text.clone(),
                    replacement_text: replacement.clone(),
                    before_line: hit.line_preview.clone(),
                    after_line,
                    source_revision: hit.source_revision,
                    selected: !read_only && !blocked,
                });
            }

            if !items.is_empty() {
                files.push(FileReplacePreview {
                    path: group.path.clone(),
                    display_path: group.display_path.clone(),
                    from_open_buffer,
                    read_only,
                    blocked_by_explorer: blocked,
                    items,
                    snapshot,
                });
            }
        }
        if files.is_empty() {
            return Err(
                "Todas las coincidencias quedaron desactualizadas; vuelve a buscar.".into(),
            );
        }
        self.preview = Some(ReplacePreview {
            query: self.query.clone(),
            replacement,
            regex: self.regex,
            case_sensitive: self.case_sensitive,
            files,
        });
        Ok(self.preview.as_ref().expect("preview just set"))
    }

    pub fn toggle_preview_item(&mut self, file_idx: usize, item_idx: usize) {
        if let Some(preview) = self.preview.as_mut()
            && let Some(file) = preview.files.get_mut(file_idx)
            && file.is_editable()
            && let Some(item) = file.items.get_mut(item_idx)
        {
            item.selected = !item.selected;
        }
    }

    pub fn toggle_preview_file(&mut self, file_idx: usize) {
        if let Some(preview) = self.preview.as_mut()
            && let Some(file) = preview.files.get_mut(file_idx)
            && file.is_editable()
        {
            let any_unselected = file.items.iter().any(|i| !i.selected);
            for item in &mut file.items {
                item.selected = any_unselected;
            }
        }
    }
}

fn build_preview_after_line(
    before_line: &str,
    line_match_range: &Range<usize>,
    replacement: &str,
) -> String {
    if !validate_utf8_hit(before_line, line_match_range, None) {
        return before_line.to_string();
    }
    let mut after = String::with_capacity(
        before_line.len() - (line_match_range.end - line_match_range.start) + replacement.len(),
    );
    after.push_str(&before_line[..line_match_range.start]);
    after.push_str(replacement);
    after.push_str(&before_line[line_match_range.end..]);
    after
}

/// Inline find/replace bar state for the active editor (`Ctrl+F` / `Ctrl+H`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LocalSearchState {
    pub open: bool,
    pub show_replace: bool,
    pub case_sensitive: bool,
    pub query: String,
    pub replace_text: String,
    pub matches: Vec<Range<usize>>,
    pub active_idx: Option<usize>,
    pub revision: Option<Revision>,
}

impl LocalSearchState {
    pub fn recompute(&mut self, text: &str, revision: Revision, cursor_byte: usize) {
        self.revision = Some(revision);
        if self.query.is_empty() {
            self.matches.clear();
            self.active_idx = None;
            return;
        }
        let dummy_cancel = AtomicBool::new(false);
        self.matches = find_literal_byte_ranges(
            text,
            &self.query,
            self.case_sensitive,
            MAX_HITS,
            &dummy_cancel,
        )
        .unwrap_or_default();
        if self.matches.is_empty() {
            self.active_idx = None;
        } else {
            let idx = self
                .matches
                .iter()
                .position(|r| r.start >= cursor_byte)
                .unwrap_or(0);
            self.active_idx = Some(idx);
        }
    }

    pub fn step(&mut self, forward: bool) -> Option<Range<usize>> {
        if self.matches.is_empty() {
            self.active_idx = None;
            return None;
        }
        let next = match (self.active_idx, forward) {
            (Some(idx), true) => (idx + 1) % self.matches.len(),
            (Some(0), false) => self.matches.len() - 1,
            (Some(idx), false) => idx - 1,
            (None, true) => 0,
            (None, false) => self.matches.len() - 1,
        };
        self.active_idx = Some(next);
        self.matches.get(next).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::EditorModel;
    use crate::explorer::InMemoryWorkspaceBackend;
    use nexo_contracts::WorkspaceId;

    #[test]
    fn literal_search_handles_unicode_crlf_and_case_folding() {
        let doc = "primer línea\r\nconst señal = 'SEÑAL café ☕';\r\n// café\r\n";
        let cancel = AtomicBool::new(false);
        let hits = find_literal_byte_ranges(doc, "señal", false, 16, &cancel).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(&doc[hits[0].clone()], "señal");
        assert_eq!(&doc[hits[1].clone()], "SEÑAL");

        let cafe_hits = find_literal_byte_ranges(doc, "café", true, 16, &cancel).unwrap();
        assert_eq!(cafe_hits.len(), 2);
        let (line, col, preview, pmr) = extract_line_snippet(doc, &cafe_hits[0]);
        assert_eq!(line, 2);
        assert!(col > 1);
        assert_eq!(&preview[pmr], "café");
        assert!(!preview.contains('\r'));
    }

    #[test]
    fn fallback_search_applies_angular_defaults_and_custom_globs() {
        let backend = Arc::new(InMemoryWorkspaceBackend::empty("angular-app"));
        backend.insert_file("src/app/app.component.ts", "export const HERO = 'nexo';\n");
        backend.insert_file(
            "src/app/app.component.spec.ts",
            "expect('nexo').toBeTruthy();\n",
        );
        backend.insert_file("node_modules/pkg/index.js", "const x = 'nexo';\n");
        backend.insert_file("dist/main.js", "nexo");
        backend.insert_file(".angular/cache.txt", "nexo");
        backend.insert_file("coverage/report.txt", "nexo");
        let excludes = parse_exclude_globs("*.spec.ts").unwrap();
        let req = GlobalSearchRequest {
            pattern: "nexo".into(),
            regex: false,
            case_sensitive: true,
            excludes,
        };
        let cancel = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel(STREAM_CHANNEL_CAP);
        let empty = HashSet::new();
        let summary =
            fallback_search_global(backend.as_ref(), &req, &cancel, &tx, &empty, 0).unwrap();
        drop(tx);
        let hits: Vec<_> = rx.iter().collect();
        assert_eq!(summary.hits, 1);
        assert_eq!(hits.len(), 1);
        assert_eq!(
            normalize_rel_display(&hits[0].path),
            "src/app/app.component.ts"
        );
    }

    #[test]
    fn worker_cancels_cleanly_under_sync_sender_backpressure() {
        struct SlowProducerBackend;
        impl WorkspaceBackend for SlowProducerBackend {
            fn workspace_name(&self) -> &str {
                "slow"
            }
            fn entries(
                &self,
                _: &Path,
            ) -> Result<Vec<crate::explorer::WorkspaceEntry>, ServiceError> {
                Ok(Vec::new())
            }
            fn read(&self, _: &Path) -> Result<crate::explorer::OpenedWorkspaceFile, ServiceError> {
                Err(ServiceError::NotFound)
            }
            fn save(
                &self,
                _: &Path,
                _: &str,
                _: String,
            ) -> Result<crate::explorer::SaveOutcome, crate::explorer::SaveFailure> {
                Err(crate::explorer::SaveFailure {
                    cause: ServiceError::NotFound,
                    recovery: None,
                })
            }
            fn search_backend(&self) -> Option<&dyn WorkspaceSearchBackend> {
                Some(self)
            }
        }
        impl WorkspaceSearchBackend for SlowProducerBackend {
            fn search_global(
                &self,
                _: &GlobalSearchRequest,
                cancelled: &AtomicBool,
                sender: &mpsc::SyncSender<GlobalSearchHit>,
            ) -> Result<GlobalSearchSummary, GlobalSearchError> {
                // Deliberately push way past STREAM_CHANNEL_CAP without reading rx.
                for i in 0..2000 {
                    send_hit_cancellable(
                        sender,
                        GlobalSearchHit {
                            path: PathBuf::from(format!("f{i}.ts")),
                            bytes: 0..4,
                            snapshot: None,
                        },
                        cancelled,
                    )?;
                }
                Ok(GlobalSearchSummary {
                    hits: 2000,
                    skipped: 0,
                    truncated: false,
                })
            }
        }

        let backend = Arc::new(SlowProducerBackend);
        let cancel = Arc::new(AtomicBool::new(false));
        let (hit_tx, _hit_rx) = mpsc::sync_channel(STREAM_CHANNEL_CAP);
        let req = GlobalSearchRequest {
            pattern: "nexo".into(),
            regex: true,
            case_sensitive: true,
            excludes: Vec::new(),
        };
        let cancel_clone = Arc::clone(&cancel);
        let handle = std::thread::spawn(move || {
            backend
                .search_backend()
                .unwrap()
                .search_global(&req, &cancel_clone, &hit_tx)
        });
        std::thread::sleep(Duration::from_millis(15));
        cancel.store(true, Ordering::Release);
        let res = handle.join().unwrap();
        assert_eq!(res, Err(GlobalSearchError::Cancelled));
    }

    #[test]
    fn state_discards_stale_workspace_and_query_batches() {
        let mut state = SearchState::new();
        let ws1 = (WorkspaceId(1), 1);
        let ws2 = (WorkspaceId(2), 2);
        let (seq1, cancel1) = state.begin_search(ws1, "foo".into(), String::new(), true, false);
        assert!(!cancel1.load(Ordering::Relaxed));

        let (_seq2, _cancel2) = state.begin_search(ws1, "bar".into(), String::new(), true, false);
        assert!(cancel1.load(Ordering::Relaxed));

        let stale_item = SearchMatchEntry {
            id: 1,
            path: PathBuf::from("a.ts"),
            display_path: "a.ts".into(),
            bytes: 0..3,
            line: 1,
            col: 1,
            line_preview: "foo".into(),
            line_match_range: 0..3,
            match_text: "foo".into(),
            source_revision: None,
            from_open_buffer: false,
            stale: false,
            snapshot: None,
        };
        assert!(!state.accept_batch(ws1, seq1, vec![stale_item.clone()]));
        assert!(!state.accept_batch(ws2, _seq2, vec![stale_item]));
        assert_eq!(state.total_hits, 0);
    }

    #[test]
    fn preview_and_atomic_replace_respect_revisions_and_boundaries() {
        let text = "const café = 1;\r\nconst café = 2;\r\n";
        let mut model = EditorModel::from_text(text);
        let rev0 = model.revision();
        assert!(!model.validate_utf8_range(&(7..10))); // inside multi-byte 'é'
        assert!(model.select_utf8_range(Some(rev0), 6..11).is_ok());
        assert_eq!(model.text().get(6..11), Some("café"));

        let matches =
            find_literal_byte_ranges(text, "café", true, 16, &AtomicBool::new(false)).unwrap();
        assert_eq!(matches.len(), 2);

        // Mutating buffer invalidates stale revision navigation & batch replace.
        let mut model_stale = EditorModel::from_text(text);
        model_stale.replace_range_bytes(0..5, "let").unwrap();
        assert!(matches!(
            model_stale.select_utf8_range(Some(rev0), matches[1].clone()),
            Err(ServiceError::StaleRevision { .. })
        ));

        // Atomic batch replace in model undoes in one Ctrl+Z.
        let edits: Vec<(Range<usize>, String)> = matches
            .into_iter()
            .map(|r| (r, "espresso".into()))
            .collect();
        let count = model.replace_ranges_bytes(Some(rev0), edits).unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            model.text(),
            "const espresso = 1;\r\nconst espresso = 2;\r\n"
        );
        assert!(model.undo().unwrap());
        assert_eq!(model.text(), text);
    }

    #[test]
    fn disk_replace_preview_and_apply_preserve_concurrent_safety() {
        let backend = Arc::new(InMemoryWorkspaceBackend::empty("ws"));
        backend.insert_file("src/main.ts", "const a = 'old';\nconst b = 'old';\n");
        let mut state = SearchState::new();
        let ws = (backend.workspace_id(), 1);
        let (seq, _) = state.begin_search(ws, "old".into(), String::new(), true, false);
        let opened = backend.read(Path::new("src/main.ts")).unwrap();
        let ranges =
            find_literal_byte_ranges(&opened.text, "old", true, 10, &AtomicBool::new(false))
                .unwrap();
        let entries: Vec<_> = ranges
            .into_iter()
            .enumerate()
            .filter_map(|(i, r)| {
                build_match_entry(
                    (i + 1) as u64,
                    Path::new("src/main.ts"),
                    &opened.text,
                    r,
                    None,
                    false,
                )
            })
            .collect();
        assert!(state.accept_batch(ws, seq, entries));
        assert!(state.finish_search(
            ws,
            seq,
            GlobalSearchSummary {
                hits: 2,
                skipped: 0,
                truncated: false
            }
        ));

        let preview_count = {
            let preview = state.build_preview("new".into(), |_| None).unwrap();
            assert_eq!(preview.selected_count(), 2);
            preview.files.len()
        };
        assert_eq!(preview_count, 1);

        // Toggle off second occurrence so only first replaces.
        state.toggle_preview_item(0, 1);
        let preview = state.preview.as_ref().unwrap();
        assert_eq!(preview.selected_count(), 1);

        let outcome = apply_disk_replacements(backend.as_ref(), &preview.files);
        assert_eq!(outcome.applied_files, 1);
        assert_eq!(outcome.applied_hits, 1);
        assert_eq!(
            backend.read(Path::new("src/main.ts")).unwrap().text,
            "const a = 'new';\nconst b = 'old';\n"
        );
    }

    #[test]
    fn external_disk_modification_and_unsaved_revision_mismatch_do_not_overwrite() {
        let backend = Arc::new(InMemoryWorkspaceBackend::empty("ws"));
        let initial_disk = "export const token = 'old';\n";
        backend.insert_file("src/ext.ts", initial_disk);

        let mut state = SearchState::new();
        let ws = (backend.workspace_id(), 1);
        let (seq, _) = state.begin_search(ws, "old".into(), String::new(), true, false);
        let ranges =
            find_literal_byte_ranges(initial_disk, "old", true, 10, &AtomicBool::new(false))
                .unwrap();
        let entries: Vec<_> = ranges
            .into_iter()
            .enumerate()
            .filter_map(|(i, r)| {
                build_match_entry(
                    (i + 1) as u64,
                    Path::new("src/ext.ts"),
                    initial_disk,
                    r,
                    None,
                    false,
                )
            })
            .collect();
        assert!(state.accept_batch(ws, seq, entries));
        assert!(state.finish_search(
            ws,
            seq,
            GlobalSearchSummary {
                hits: 1,
                skipped: 0,
                truncated: false
            }
        ));
        let preview_files = state
            .build_preview("new".into(), |_| None)
            .unwrap()
            .files
            .clone();

        // Simulate external writer changing the file on disk before user clicks Apply.
        let external_disk = "/* edited externally */\nexport const token = 'different';\n";
        backend.insert_file("src/ext.ts", external_disk);
        let outcome = apply_disk_replacements(backend.as_ref(), &preview_files);
        assert_eq!(outcome.applied_files, 0);
        assert_eq!(outcome.applied_hits, 0);
        assert_eq!(outcome.skipped_stale, 1);
        assert!(!outcome.errors.is_empty());
        assert_eq!(
            backend.read(Path::new("src/ext.ts")).unwrap().text,
            external_disk
        );

        // Unsaved dirty buffer edited after search must reject stale-revision replacement.
        let mut model = EditorModel::from_text("const val = 'old';\n");
        let search_rev = model.revision();
        let dirty_ranges =
            find_literal_byte_ranges(model.text(), "old", true, 10, &AtomicBool::new(false))
                .unwrap();
        // User keeps typing unsaved edits, advancing revision.
        model
            .replace_range_bytes(0..0, "// unsaved work\n")
            .unwrap();
        let unsaved_snapshot = model.text().to_string();
        let edits = dirty_ranges
            .into_iter()
            .map(|r| (r, "new".to_string()))
            .collect();
        assert!(matches!(
            model.replace_ranges_bytes(Some(search_rev), edits),
            Err(ServiceError::StaleRevision { .. })
        ));
        assert_eq!(model.text(), unsaved_snapshot);
    }

    #[test]
    fn case_distinct_files_preserve_separate_groups_previews_and_disk_targets() {
        assert_ne!(
            normalize_rel_key(Path::new("src/A.ts")),
            normalize_rel_key(Path::new("src/a.ts"))
        );
        assert_eq!(
            normalize_rel_key(Path::new("./src\\A.ts")),
            normalize_rel_key(Path::new("src/A.ts"))
        );

        let backend = Arc::new(InMemoryWorkspaceBackend::empty("case-ws"));
        backend.insert_file("src/A.ts", "export const upper = 'needle';\n");
        backend.insert_file("src/a.ts", "export const lower = 'needle';\n");

        let open_docs = vec![OpenDocumentSnapshot {
            path: PathBuf::from("src/A.ts"),
            revision: Revision(7),
            read_only: false,
            text: "export const upper = 'needle';\n// dirty needle\n".to_string(),
        }];

        let (tx, rx) = mpsc::sync_channel(EVENT_CHANNEL_CAP);
        let cancel = Arc::new(AtomicBool::new(false));
        let req = GlobalSearchRequest {
            pattern: "needle".into(),
            regex: false,
            case_sensitive: true,
            excludes: Vec::new(),
        };
        run_search_worker(Arc::clone(&backend) as _, req, open_docs, cancel, tx);

        let mut state = SearchState::new();
        let ws = (backend.workspace_id(), 1);
        let (seq, _) = state.begin_search(ws, "needle".into(), String::new(), true, false);
        for ev in rx {
            match ev {
                SearchWorkerEvent::Batch(items) => {
                    assert!(state.accept_batch(ws, seq, items));
                }
                SearchWorkerEvent::Finished(summary) => {
                    assert!(state.finish_search(ws, seq, summary));
                }
                SearchWorkerEvent::Error(err) => panic!("unexpected error: {err:?}"),
            }
        }

        assert_eq!(state.groups.len(), 2, "A.ts and a.ts must stay separate");
        let upper_group = state
            .groups
            .iter()
            .find(|g| g.display_path == "src/A.ts")
            .expect("upper group");
        let lower_group = state
            .groups
            .iter()
            .find(|g| g.display_path == "src/a.ts")
            .expect("lower group");
        assert_eq!(upper_group.hits.len(), 2);
        assert!(upper_group.hits.iter().all(|h| h.from_open_buffer));
        assert_eq!(lower_group.hits.len(), 1);
        assert!(!lower_group.hits[0].from_open_buffer);

        let mut open_infos = std::collections::HashMap::new();
        open_infos.insert(
            normalize_rel_key(Path::new("src/A.ts")),
            OpenTabSearchInfo {
                path: PathBuf::from("src/A.ts"),
                revision: Revision(7),
                is_dirty: true,
                is_read_only: false,
                is_blocked_by_explorer: false,
            },
        );
        let lower_idx = {
            let preview = state
                .build_preview("patched".into(), |p| {
                    open_infos.get(&normalize_rel_key(p)).cloned()
                })
                .unwrap();
            assert_eq!(preview.files.len(), 2);
            let u_idx = preview
                .files
                .iter()
                .position(|f| f.display_path == "src/A.ts")
                .unwrap();
            let l_idx = preview
                .files
                .iter()
                .position(|f| f.display_path == "src/a.ts")
                .unwrap();
            assert!(preview.files[u_idx].from_open_buffer);
            assert!(!preview.files[l_idx].from_open_buffer);
            u_idx
        };
        // Deselect A.ts so only a.ts is replaced on disk.
        state.toggle_preview_file(lower_idx);
        let files = state.preview.as_ref().unwrap().files.clone();
        let outcome = apply_disk_replacements(backend.as_ref(), &files);
        assert_eq!(outcome.applied_files, 1);
        assert_eq!(outcome.applied_hits, 1);
        assert_eq!(
            backend.read(Path::new("src/a.ts")).unwrap().text,
            "export const lower = 'patched';\n"
        );
        assert_eq!(
            backend.read(Path::new("src/A.ts")).unwrap().text,
            "export const upper = 'needle';\n// dirty needle\n".replace("// dirty needle\n", "")
        );
    }

    #[test]
    fn regex_worker_rejects_disk_hit_when_open_buffer_differs_and_enforces_provenance() {
        struct FixedRegexBackend;
        impl WorkspaceSearchBackend for FixedRegexBackend {
            fn search_global(
                &self,
                _: &GlobalSearchRequest,
                _: &AtomicBool,
                sender: &mpsc::SyncSender<GlobalSearchHit>,
            ) -> Result<GlobalSearchSummary, GlobalSearchError> {
                sender
                    .send(GlobalSearchHit {
                        path: PathBuf::from("src/app.ts"),
                        bytes: 0..5,
                        snapshot: None,
                    })
                    .unwrap();
                sender
                    .send(GlobalSearchHit {
                        path: PathBuf::from("src/clean.ts"),
                        bytes: 0..5,
                        snapshot: None,
                    })
                    .unwrap();
                Ok(GlobalSearchSummary {
                    hits: 2,
                    skipped: 0,
                    truncated: false,
                })
            }
        }

        struct RegexTestWorkspace {
            inner: InMemoryWorkspaceBackend,
        }
        impl WorkspaceBackend for RegexTestWorkspace {
            fn workspace_id(&self) -> WorkspaceId {
                self.inner.workspace_id()
            }
            fn workspace_name(&self) -> &str {
                self.inner.workspace_name()
            }
            fn entries(
                &self,
                rel: &Path,
            ) -> Result<Vec<crate::explorer::WorkspaceEntry>, ServiceError> {
                self.inner.entries(rel)
            }
            fn read(
                &self,
                rel: &Path,
            ) -> Result<crate::explorer::OpenedWorkspaceFile, ServiceError> {
                self.inner.read(rel)
            }
            fn save(
                &self,
                rel: &Path,
                expected: &str,
                text: String,
            ) -> Result<crate::explorer::SaveOutcome, crate::explorer::SaveFailure> {
                self.inner.save(rel, expected, text)
            }
            fn search_backend(&self) -> Option<&dyn WorkspaceSearchBackend> {
                Some(&FixedRegexBackend)
            }
        }

        let ws_backend = Arc::new(RegexTestWorkspace {
            inner: InMemoryWorkspaceBackend::empty("regex-ws"),
        });
        ws_backend.inner.insert_file("src/app.ts", "alpha = 1;\n");
        ws_backend.inner.insert_file("src/clean.ts", "alpha = 2;\n");

        // `src/app.ts` open buffer has different text whose bytes 0..5 are still valid UTF-8 ("hello").
        let open_docs = vec![
            OpenDocumentSnapshot {
                path: PathBuf::from("src/app.ts"),
                revision: Revision(3),
                read_only: false,
                text: "hello = 1;\n".to_string(),
            },
            OpenDocumentSnapshot {
                path: PathBuf::from("src/clean.ts"),
                revision: Revision(1),
                read_only: false,
                text: "alpha = 2;\n".to_string(),
            },
        ];

        let (tx, rx) = mpsc::sync_channel(EVENT_CHANNEL_CAP);
        let cancel = Arc::new(AtomicBool::new(false));
        let req = GlobalSearchRequest {
            pattern: "alpha".into(),
            regex: true,
            case_sensitive: true,
            excludes: Vec::new(),
        };
        run_search_worker(Arc::clone(&ws_backend) as _, req, open_docs, cancel, tx);

        let mut entries = Vec::new();
        let mut final_summary = None;
        for ev in rx {
            match ev {
                SearchWorkerEvent::Batch(items) => entries.extend(items),
                SearchWorkerEvent::Finished(s) => final_summary = Some(s),
                SearchWorkerEvent::Error(err) => panic!("unexpected error: {err:?}"),
            }
        }
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].display_path, "src/clean.ts");
        assert_eq!(entries[0].match_text, "alpha");
        assert_eq!(entries[0].source_revision, Some(Revision(1)));
        assert!(entries[0].from_open_buffer);
        assert_eq!(final_summary.unwrap().skipped, 1);

        // Preview must reject an open-buffer hit when its tab was closed or revision moved.
        let mut state = SearchState::new();
        let ws = (ws_backend.workspace_id(), 1);
        let (seq, _) = state.begin_search(ws, "alpha".into(), String::new(), true, true);
        assert!(state.accept_batch(ws, seq, entries));
        assert!(state.finish_search(ws, seq, final_summary.unwrap()));
        assert!(state.build_preview("beta".into(), |_| None).is_err());
        assert!(
            state
                .build_preview("beta".into(), |_| Some(OpenTabSearchInfo {
                    path: PathBuf::from("src/clean.ts"),
                    revision: Revision(2),
                    is_dirty: true,
                    is_read_only: false,
                    is_blocked_by_explorer: false,
                }))
                .is_err()
        );
    }
}
