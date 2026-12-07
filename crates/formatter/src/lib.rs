//! On-demand formatting with explicitly approved provider installations.

pub mod approval;
mod process;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvError, TryRecvError},
    },
    thread,
};

use nexo_contracts::{
    Edit, TextRange,
    formatter::{FormatError, FormatLanguage, FormatRequest, FormatResult},
};

const MAX_INPUT: usize = 2 * 1024 * 1024;
const MAX_OUTPUT: usize = 4 * 1024 * 1024;

/// Paths supplied by the application after the user approves an installation.
/// No provider is resolved from PATH, the project, or a package runner.
#[derive(Clone, Debug)]
pub enum ApprovedProvider {
    Prettier { node: PathBuf, cli: PathBuf },
    Biome { executable: PathBuf },
}

impl ApprovedProvider {
    pub fn supports(&self, language: FormatLanguage) -> bool {
        !matches!(
            (self, language),
            (Self::Biome { .. }, FormatLanguage::Angular)
        )
    }
}

pub struct Formatter {
    private_root: PathBuf,
    busy: Arc<AtomicBool>,
}

pub struct FormatTicket {
    result: Receiver<Result<FormatResult, FormatError>>,
    cancelled: Arc<AtomicBool>,
}

impl FormatTicket {
    pub fn try_recv(&self) -> Result<Result<FormatResult, FormatError>, TryRecvError> {
        self.result.try_recv()
    }

    /// Wait on a background task, never on the GUI thread.
    pub fn recv(&self) -> Result<Result<FormatResult, FormatError>, RecvError> {
        self.result.recv()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

impl Drop for FormatTicket {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct JobSlot(Arc<AtomicBool>);

impl Drop for JobSlot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Formatter {
    /// The application supplies a private, per-user directory it controls.
    pub fn new(private_root: PathBuf) -> Self {
        Self {
            private_root,
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Starts one one-shot worker. No filesystem or subprocess work happens on
    /// the calling thread. A second request receives Busy instead of queueing.
    pub fn try_submit(
        &self,
        provider: ApprovedProvider,
        request: FormatRequest,
    ) -> Result<FormatTicket, FormatError> {
        if !provider.supports(request.language) {
            return Err(FormatError::UnsupportedLanguage);
        }
        self.submit_with(request, move |_| Ok(provider))
    }

    fn submit_with(
        &self,
        request: FormatRequest,
        provider: impl FnOnce(&FormatRequest) -> Result<ApprovedProvider, FormatError> + Send + 'static,
    ) -> Result<FormatTicket, FormatError> {
        if request.text.len() > MAX_INPUT {
            return Err(FormatError::Limit);
        }
        self.busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| FormatError::Busy)?;
        let slot = JobSlot(Arc::clone(&self.busy));
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let root = self.private_root.clone();
        let (send, result) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("nexo-formatter".into())
            .spawn(move || {
                let value = provider(&request).and_then(|provider| {
                    if !provider.supports(request.language) {
                        return Err(FormatError::UnsupportedLanguage);
                    }
                    format_document(&root, provider, request, &worker_cancelled)
                });
                drop(slot);
                let _ = send.try_send(value);
            })?;
        Ok(FormatTicket { result, cancelled })
    }
}

fn trusted_path(path: &Path, workspace: Option<&Path>) -> Result<PathBuf, FormatError> {
    if !path.is_absolute() {
        return Err(FormatError::UntrustedLocation);
    }
    let resolved = fs::canonicalize(path)?;
    if workspace.is_some_and(|root| path.starts_with(root) || resolved.starts_with(root)) {
        return Err(FormatError::UntrustedLocation);
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};

        // Node cannot load an entry point through a Win32 verbatim path.
        // Convert only canonical local drive paths after the trust check.
        let mut components = resolved.components();
        if let Some(Component::Prefix(prefix)) = components.next()
            && let Prefix::VerbatimDisk(drive) = prefix.kind()
            && components.next() == Some(Component::RootDir)
        {
            return Ok(
                PathBuf::from(format!("{}:\\", char::from(drive))).join(components.as_path())
            );
        }
        Err(FormatError::UntrustedLocation)
    }
    #[cfg(not(windows))]
    Ok(resolved)
}

fn format_document(
    root: &Path,
    provider: ApprovedProvider,
    request: FormatRequest,
    cancelled: &AtomicBool,
) -> Result<FormatResult, FormatError> {
    if request.text.contains('\0') {
        return Err(FormatError::InvalidOutput);
    }
    let ending = LineEnding::detect(&request.text)?;
    if request.version.workspace.is_some() != request.workspace_root.is_some() {
        return Err(FormatError::UntrustedLocation);
    }
    let workspace = request
        .workspace_root
        .as_deref()
        .map(fs::canonicalize)
        .transpose()?;
    let root = trusted_path(root, workspace.as_deref())?;
    let provider = match provider {
        ApprovedProvider::Prettier { node, cli } => ApprovedProvider::Prettier {
            node: trusted_path(&node, workspace.as_deref())?,
            cli: trusted_path(&cli, workspace.as_deref())?,
        },
        ApprovedProvider::Biome { executable } => ApprovedProvider::Biome {
            executable: trusted_path(&executable, workspace.as_deref())?,
        },
    };
    if cancelled.load(Ordering::Acquire) {
        return Err(FormatError::Cancelled);
    }
    let bytes = process::run(
        &root,
        &provider,
        request.language,
        ending,
        &request.text,
        cancelled,
    )?;
    let output = String::from_utf8(bytes).map_err(|_| FormatError::InvalidOutput)?;
    if output.contains('\0') || (!request.text.trim().is_empty() && output.trim().is_empty()) {
        return Err(FormatError::InvalidOutput);
    }
    if ending.has_other_endings(&output) {
        return Err(FormatError::InvalidOutput);
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(FormatError::Cancelled);
    }
    Ok(FormatResult::new(
        request.version,
        make_edit(&request.text, &output),
    ))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LineEnding {
    Lf,
    CrLf,
}

impl LineEnding {
    fn detect(text: &str) -> Result<Self, FormatError> {
        let ending = if text.contains("\r\n") {
            Self::CrLf
        } else {
            Self::Lf
        };
        if ending.has_other_endings(text) {
            return Err(FormatError::UnsupportedLineEndings);
        }
        Ok(ending)
    }

    fn has_other_endings(self, text: &str) -> bool {
        let bytes = text.as_bytes();
        bytes.iter().enumerate().any(|(index, &byte)| match byte {
            b'\r' => bytes.get(index + 1) != Some(&b'\n') || self == Self::Lf,
            b'\n' => self == Self::CrLf && (index == 0 || bytes[index - 1] != b'\r'),
            _ => false,
        })
    }

    fn cli_value(self) -> &'static str {
        match self {
            Self::Lf => "lf",
            Self::CrLf => "crlf",
        }
    }
}

fn valid_boundary(text: &str, byte: usize) -> bool {
    text.is_char_boundary(byte)
        && !(byte > 0 && text.as_bytes().get(byte - 1..byte + 1) == Some(b"\r\n"))
}

fn make_edit(before: &str, after: &str) -> Option<Edit> {
    if before == after {
        return None;
    }
    let mut start = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !valid_boundary(before, start) || !valid_boundary(after, start) {
        start -= 1;
    }
    let mut suffix = before[start..]
        .bytes()
        .rev()
        .zip(after[start..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !valid_boundary(before, before.len() - suffix)
        || !valid_boundary(after, after.len() - suffix)
    {
        suffix -= 1;
    }
    Some(Edit {
        range: TextRange(start..before.len() - suffix),
        replacement: after[start..after.len() - suffix].to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_contracts::{DocumentId, Revision, WorkspaceId, formatter::FormatVersion};
    use nexo_editor_core::{DocumentBuffer, EditHistory};
    use std::time::Instant;

    fn version() -> FormatVersion {
        FormatVersion {
            workspace: Some(WorkspaceId(1)),
            document: DocumentId(2),
            generation: 3,
            revision: Revision(0),
            request_id: 4,
        }
    }

    #[test]
    fn one_transaction_preserves_unicode_and_crlf_and_can_be_undone() {
        let before = "const café='🚀'\r\nconst x=1\r\n";
        let after = "const café = \"🚀\";\r\nconst x = 1;\r\n";
        let version = version();
        let edit = FormatResult::new(version, make_edit(before, after))
            .into_edit(version)
            .unwrap()
            .unwrap();
        let mut history = EditHistory::new(DocumentBuffer::new(before));
        history
            .apply_transaction(version.revision, &[edit])
            .unwrap();
        let mut formatted = Vec::new();
        history.buffer().write_to(&mut formatted).unwrap();
        assert_eq!(formatted, after.as_bytes());
        assert!(history.undo().unwrap());
        let mut restored = Vec::new();
        history.buffer().write_to(&mut restored).unwrap();
        assert_eq!(restored, before.as_bytes());
        assert!(!history.undo().unwrap());
    }

    #[test]
    fn rejects_stale_results_after_edit_rename_or_replacement_request() {
        let version = version();
        for current in [
            FormatVersion {
                revision: Revision(1),
                ..version
            },
            FormatVersion {
                generation: 4,
                ..version
            },
            FormatVersion {
                request_id: 5,
                ..version
            },
            FormatVersion {
                workspace: None,
                ..version
            },
        ] {
            assert_eq!(
                FormatResult::new(version, make_edit("a", "b")).into_edit(current),
                Err(FormatError::Stale)
            );
        }
        assert!(make_edit("same", "same").is_none());
    }

    #[test]
    fn diff_never_splits_a_scalar_or_a_crlf() {
        for (before, after) in [("é!", "ê!"), ("a\r\nb", "a\nb"), ("👋x", "🤚x")] {
            let edit = make_edit(before, after).unwrap();
            let mut actual = before.to_owned();
            assert!(valid_boundary(before, edit.range.0.start));
            assert!(valid_boundary(before, edit.range.0.end));
            actual.replace_range(edit.range.0, &edit.replacement);
            assert_eq!(actual, after);
        }
        assert_eq!(
            LineEnding::detect("a\r\nb\n"),
            Err(FormatError::UnsupportedLineEndings)
        );
    }

    #[test]
    fn rejects_a_workspace_provider_before_spawning_it() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let root = temp.path().join("runtime");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&root).unwrap();
        let executable = workspace.join("unapproved.exe");
        fs::write(&executable, "this must never be executed").unwrap();
        let ticket = Formatter::new(root)
            .try_submit(
                ApprovedProvider::Biome { executable },
                FormatRequest {
                    version: version(),
                    language: FormatLanguage::JavaScript,
                    text: "const a=1;".into(),
                    workspace_root: Some(workspace),
                },
            )
            .unwrap();
        assert_eq!(
            ticket.recv().unwrap().unwrap_err(),
            FormatError::UntrustedLocation
        );
    }

    #[test]
    #[ignore = "requires an explicitly selected Node test installation"]
    fn bounds_subprocesses_and_keeps_only_one_job_in_flight() {
        let temp = tempfile::tempdir().unwrap();
        let cli = temp.path().join("provider.cjs");
        let provider = ApprovedProvider::Prettier {
            node: std::env::var_os("NEXO_TEST_NODE").unwrap().into(),
            cli: cli.clone(),
        };
        let request = || FormatRequest {
            version: FormatVersion {
                workspace: None,
                ..version()
            },
            language: FormatLanguage::JavaScript,
            text: "const x=1;".into(),
            workspace_root: None,
        };
        let formatter = Formatter::new(temp.path().to_owned());
        fs::write(&cli, "setInterval(() => {}, 1000);").unwrap();
        let first = formatter.try_submit(provider.clone(), request()).unwrap();
        assert_eq!(
            formatter.try_submit(provider.clone(), request()).err(),
            Some(FormatError::Busy)
        );
        first.cancel();
        assert_eq!(first.recv().unwrap().unwrap_err(), FormatError::Cancelled);
        let timed_out = formatter.try_submit(provider.clone(), request()).unwrap();
        assert_eq!(timed_out.recv().unwrap().unwrap_err(), FormatError::Timeout);
        fs::write(&cli, "process.stdout.write(Buffer.alloc(4194305, 120));").unwrap();
        let output = formatter.try_submit(provider.clone(), request()).unwrap();
        assert_eq!(output.recv().unwrap().unwrap_err(), FormatError::Limit);
        fs::write(&cli, "process.stdout.write(Buffer.from([255]));").unwrap();
        let invalid = formatter.try_submit(provider, request()).unwrap();
        assert_eq!(
            invalid.recv().unwrap().unwrap_err(),
            FormatError::InvalidOutput
        );
    }

    #[test]
    #[ignore = "requires explicitly selected Prettier, Node and Biome test installations"]
    fn formats_all_first_wave_languages_with_real_providers() {
        let node = std::env::var_os("NEXO_TEST_NODE").unwrap().into();
        let cli = std::env::var_os("NEXO_TEST_PRETTIER").unwrap().into();
        let executable = std::env::var_os("NEXO_TEST_BIOME").unwrap().into();
        let providers = [
            ApprovedProvider::Prettier { node, cli },
            ApprovedProvider::Biome { executable },
        ];
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let root = temp.path().join("runtime");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(
            workspace.join("prettier.config.cjs"),
            "throw Error('project config executed');",
        )
        .unwrap();
        fs::write(workspace.join("biome.json"), "not valid JSON").unwrap();
        let formatter = Formatter::new(root);
        let cases = [
            (
                FormatLanguage::Html,
                "<div  id = \"x\"><span>ñ 🚀</span></div>\r\n",
            ),
            (
                FormatLanguage::Angular,
                "@if (ready) {<div>{{ title }}</div>}\r\n",
            ),
            (FormatLanguage::Css, "a{color:red}\r\n"),
            (FormatLanguage::JavaScript, "const a={n:1}\r\n"),
            (FormatLanguage::TypeScript, "const x:number=1\r\n"),
        ];
        for provider in providers {
            for (language, text) in cases {
                if !provider.supports(language) {
                    continue;
                }
                let version = version();
                let start = Instant::now();
                let ticket = formatter
                    .try_submit(
                        provider.clone(),
                        FormatRequest {
                            version,
                            language,
                            text: text.into(),
                            workspace_root: Some(workspace.clone()),
                        },
                    )
                    .unwrap();
                let response = ticket.recv().unwrap().unwrap_or_else(|err| {
                    panic!("{provider:?} {language:?}: {err:?}");
                });
                let edit = response
                    .into_edit(version)
                    .unwrap()
                    .expect("unformatted fixture");
                let mut formatted = text.to_owned();
                formatted.replace_range(edit.range.0, &edit.replacement);
                assert_eq!(LineEnding::detect(&formatted), Ok(LineEnding::CrLf));
                if language == FormatLanguage::Angular {
                    assert!(formatted.contains("@if") && formatted.contains("{{ title }}"));
                }
                println!(
                    "{language:?}: {:.1} ms",
                    start.elapsed().as_secs_f64() * 1000.
                );
            }
        }
    }
}
