//! Worker-facing boundary for the welcome screen's recent projects.

use std::{
    io,
    path::{Path, PathBuf},
};

/// All methods may access disk and must run outside the GUI thread.
pub trait RecentWorkspaceService: Send + Sync {
    /// Entries in newest-first order, including unavailable paths.
    fn list(&self) -> io::Result<Vec<PathBuf>>;

    /// Remove the exact stored path and return the updated list.
    fn forget(&self, path: &Path) -> io::Result<Vec<PathBuf>>;
}
