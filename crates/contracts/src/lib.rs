//! Shared domain types and service boundaries for the editor and native UI.

pub mod explorer;
pub mod formatter;
pub mod git;
pub mod recent;
pub mod terminal;

use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct DocumentId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct WorkspaceId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Revision(pub u64);

/// A UTF-8 byte range measured in the document at the expected revision.
/// Both endpoints must be scalar boundaries, and the end is exclusive.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextRange(pub std::ops::Range<usize>);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Document {
    pub id: DocumentId,
    pub revision: Revision,
    pub path: Option<PathBuf>,
    pub text: Arc<str>,
    pub dirty: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Edit {
    pub range: TextRange,
    pub replacement: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub root: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Command {
    OpenDocument {
        workspace: WorkspaceId,
        path: PathBuf,
    },
    ApplyEdit {
        document: DocumentId,
        expected: Revision,
        edit: Edit,
    },
    SaveDocument {
        document: DocumentId,
        expected: Revision,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Event {
    DocumentOpened(Document),
    DocumentChanged {
        document: DocumentId,
        revision: Revision,
    },
    DocumentSaved {
        document: DocumentId,
        revision: Revision,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ServiceError {
    NotFound,
    StaleRevision { actual: Revision },
    InvalidRange,
    OutsideWorkspace,
    ExternalModification,
    UnsupportedContent,
    ResourceLimit,
    Cancelled,
    Io(std::io::ErrorKind),
}

/// Services that may block are called by the application on a worker.
/// Implementations reject invalid edits without changing the document.
pub trait DocumentService: Send + Sync {
    fn snapshot(&self, id: DocumentId) -> Result<Document, ServiceError>;
    fn apply_edit(
        &self,
        id: DocumentId,
        expected: Revision,
        edit: Edit,
    ) -> Result<Document, ServiceError>;
}

pub trait WorkspaceService: Send + Sync {
    fn workspace(&self, id: WorkspaceId) -> Result<Workspace, ServiceError>;

    /// Resolve paths inside the workspace, including after following symlinks.
    fn open_document(&self, id: WorkspaceId, path: PathBuf) -> Result<Document, ServiceError>;
}

pub trait CommandService: Send + Sync {
    /// Return the resulting event. The application owns bounded event delivery.
    fn execute(&self, command: Command) -> Result<Event, ServiceError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn services_can_cross_the_worker_boundary() {
        fn assert_worker_safe<T: Send + Sync + ?Sized>() {}
        assert_worker_safe::<dyn DocumentService>();
        assert_worker_safe::<dyn WorkspaceService>();
        assert_worker_safe::<dyn CommandService>();
        assert_worker_safe::<dyn terminal::TerminalService>();
        assert_worker_safe::<terminal::TerminalEvent>();
        assert_worker_safe::<Document>();
        assert_worker_safe::<Command>();
        assert_worker_safe::<Event>();
    }

    #[test]
    fn edits_reference_utf8_bytes_at_an_explicit_revision() {
        let text = "a🚀b";
        let command = Command::ApplyEdit {
            document: DocumentId(1),
            expected: Revision(7),
            edit: Edit {
                range: TextRange(1..5),
                replacement: "x".into(),
            },
        };
        let Command::ApplyEdit { expected, edit, .. } = command else {
            panic!("expected an edit");
        };
        assert_eq!(expected, Revision(7));
        assert_eq!(text.get(edit.range.0), Some("🚀"));
    }
}
