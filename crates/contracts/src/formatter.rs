//! Revisioned, document-only formatting. Providers never apply changes.

use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{DocumentId, Edit, Revision, WorkspaceId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormatLanguage {
    Html,
    Angular,
    Css,
    JavaScript,
    TypeScript,
}

impl FormatLanguage {
    /// Explicit Angular selection also supports templates with ordinary .html names.
    pub fn from_filename(name: &str) -> Option<Self> {
        let (stem, extension) = name.rsplit_once('.')?;
        match extension.to_ascii_lowercase().as_str() {
            "html" if stem.to_ascii_lowercase().ends_with(".component") => Some(Self::Angular),
            "html" | "htm" => Some(Self::Html),
            "css" => Some(Self::Css),
            "js" | "mjs" | "cjs" => Some(Self::JavaScript),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FormatVersion {
    pub workspace: Option<WorkspaceId>,
    pub document: DocumentId,
    pub generation: u64,
    pub revision: Revision,
    pub request_id: u64,
}

pub struct FormatRequest {
    pub version: FormatVersion,
    pub language: FormatLanguage,
    pub text: Arc<str>,
    /// The root is used only for trust checks and never given to the provider.
    pub workspace_root: Option<PathBuf>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum FormatError {
    Busy,
    Cancelled,
    Timeout,
    Stale,
    UnsupportedLanguage,
    UntrustedLocation,
    ApprovalRequired,
    UnsupportedLineEndings,
    Limit,
    InvalidOutput,
    ProviderFailed(Option<i32>),
    Io(io::ErrorKind),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormatProviderId {
    Prettier,
    Biome,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FormatterInstallation {
    Prettier {
        node: PathBuf,
        cli: PathBuf,
        package: PathBuf,
    },
    Biome {
        executable: PathBuf,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormatterApproval {
    pub installation: FormatterInstallation,
    pub version: String,
    pub sha256: [u8; 32],
}

/// Wait only on a background task. Dropping an unfinished ticket cancels it.
pub trait FormatJob: Send {
    fn wait(self: Box<Self>) -> Result<FormatResult, FormatError>;
}

/// Application-injected service. Submission must not perform filesystem I/O
/// on the caller's thread.
pub trait FormatterService: Send + Sync {
    /// Worker only. Hashes the selected installation without executing or approving it.
    fn inspect(
        &self,
        installation: FormatterInstallation,
        version: String,
        workspace: Option<&Path>,
    ) -> Result<FormatterApproval, FormatError>;

    /// Worker only. Call after explicit consent for this exact inspected record.
    /// The service revalidates the installation and fingerprint before persisting it.
    fn approve(
        &self,
        approval: &FormatterApproval,
        workspace: Option<&Path>,
    ) -> Result<(), FormatError>;

    fn submit(
        &self,
        provider: FormatProviderId,
        request: FormatRequest,
    ) -> Result<Box<dyn FormatJob>, FormatError>;
}

impl From<io::Error> for FormatError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

#[derive(Debug)]
pub struct FormatResult {
    version: FormatVersion,
    edit: Option<Edit>,
}

impl FormatResult {
    pub fn new(version: FormatVersion, edit: Option<Edit>) -> Self {
        Self { version, edit }
    }

    /// Check against live editor state and the newest request before applying.
    /// A successful edit is one history transaction at `current.revision`.
    pub fn into_edit(self, current: FormatVersion) -> Result<Option<Edit>, FormatError> {
        if self.version != current {
            return Err(FormatError::Stale);
        }
        Ok(self.edit)
    }
}
