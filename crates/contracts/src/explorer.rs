//! Explorer mutations performed by a workspace service on a background worker.

use std::io;
use std::path::{Path, PathBuf};

use crate::WorkspaceId;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExplorerEntryKind {
    File,
    Directory,
}

/// The editor determines the context of the active path literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathContext {
    TypeScriptImport,
    JavaScriptImport,
    HtmlResource,
    CssResource,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PathSuggestion {
    /// Replace the full typed prefix. A trailing slash invites another query.
    pub insert: String,
    pub is_directory: bool,
}

/// Provider-defined identity and version data. Consumers pass it back unchanged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExplorerEntryStamp {
    pub volume: u64,
    pub file_id: [u8; 16],
    pub created: i64,
    pub modified: i64,
    pub changed: i64,
    pub size: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExplorerTarget {
    pub workspace: WorkspaceId,
    pub path: PathBuf,
    pub kind: ExplorerEntryKind,
    pub stamp: ExplorerEntryStamp,
    /// The provider's observation of the containing directory.
    pub parent_identity: ExplorerDirectoryIdentity,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExplorerDirectoryIdentity {
    pub volume: u64,
    pub file_id: [u8; 16],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExplorerMutation {
    Create {
        parent: PathBuf,
        parent_identity: ExplorerDirectoryIdentity,
        name: String,
        kind: ExplorerEntryKind,
    },
    Rename {
        target: ExplorerTarget,
        name: String,
    },
    /// Move the selected entry to local recovery after explicit confirmation.
    Remove { target: ExplorerTarget },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExplorerChange {
    Created {
        path: PathBuf,
        kind: ExplorerEntryKind,
        /// Identity captured from the new directory handle before it is released.
        directory_identity: Option<ExplorerDirectoryIdentity>,
    },
    Renamed {
        from: PathBuf,
        to: PathBuf,
        kind: ExplorerEntryKind,
    },
    Removed {
        path: PathBuf,
        recovery: PathBuf,
        kind: ExplorerEntryKind,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExplorerMutationResult {
    pub workspace: WorkspaceId,
    pub change: ExplorerChange,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ExplorerMutationError {
    InvalidName,
    OutsideWorkspace,
    ProtectedPath,
    UnsupportedEntry,
    AlreadyExists,
    NotFound,
    Conflict,
    WrongWorkspace,
    PermissionDenied,
    Busy,
    Io(io::ErrorKind),
}

pub trait ExplorerMutations: Send + Sync {
    fn inspect_create_parent(
        &self,
        _workspace: WorkspaceId,
        _path: &Path,
    ) -> Result<ExplorerDirectoryIdentity, ExplorerMutationError> {
        Err(ExplorerMutationError::UnsupportedEntry)
    }

    fn inspect_explorer_target(
        &self,
        workspace: WorkspaceId,
        path: &Path,
    ) -> Result<ExplorerTarget, ExplorerMutationError>;

    fn mutate_explorer(
        &self,
        workspace: WorkspaceId,
        operation: ExplorerMutation,
    ) -> Result<ExplorerMutationResult, ExplorerMutationError>;
}
