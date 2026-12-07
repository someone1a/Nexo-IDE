//! Per-user history of successfully opened workspaces.

use std::{
    fs::{self, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
};

use super::{read_versioned, save_versioned};

const MAX_RECENT: usize = 20;

/// Store inside an application-owned directory. Call the methods off the UI thread.
pub struct RecentWorkspaces {
    directory: PathBuf,
}

impl RecentWorkspaces {
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }

    /// Paths in newest-first order. Keep missing paths available for explicit removal.
    pub fn list(&self) -> io::Result<Vec<PathBuf>> {
        match read_versioned::<Vec<PathBuf>>(&self.path()) {
            Ok(paths)
                if paths.len() <= MAX_RECENT && paths.iter().all(|path| path.is_absolute()) =>
            {
                Ok(paths)
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid recent workspace history",
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// Record only after accepting a workspace transition.
    pub fn record_opened(&self, root: &Path) -> io::Result<Vec<PathBuf>> {
        if !root.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workspace path must be absolute",
            ));
        }
        let canonical = root.canonicalize()?;
        if !canonical.metadata()?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workspace must be a directory",
            ));
        }
        self.update(|paths| {
            if paths.first() == Some(&canonical) {
                return false;
            }
            paths.retain(|path| path != &canonical);
            paths.insert(0, canonical);
            paths.truncate(MAX_RECENT);
            true
        })
    }

    /// Remove an exact stored path even if the workspace no longer exists.
    pub fn forget(&self, root: &Path) -> io::Result<Vec<PathBuf>> {
        self.update(|paths| {
            let count = paths.len();
            paths.retain(|path| path != root);
            paths.len() != count
        })
    }

    fn path(&self) -> PathBuf {
        self.directory.join("recent-workspaces.json")
    }

    fn update(&self, edit: impl FnOnce(&mut Vec<PathBuf>) -> bool) -> io::Result<Vec<PathBuf>> {
        fs::create_dir_all(&self.directory)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory.join("recent-workspaces.lock"))?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
            TryLockError::Error(error) => error,
        })?;
        let mut paths = self.list()?;
        if edit(&mut paths) {
            save_versioned(&self.path(), &paths)?;
        }
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_workspaces_are_bounded_deduplicated_and_removable_after_deletion() {
        let temp = tempfile::tempdir().unwrap();
        let store = RecentWorkspaces::new(temp.path().join("state"));
        for i in 0..=MAX_RECENT {
            let workspace = temp.path().join(format!("proyecto-á-{i}"));
            fs::create_dir(&workspace).unwrap();
            store.record_opened(&workspace).unwrap();
        }
        let old = temp.path().join("proyecto-á-1");
        let opened = store.record_opened(&old.join(".")).unwrap();
        assert_eq!(opened.len(), MAX_RECENT);
        assert_eq!(opened[0], old.canonicalize().unwrap());
        assert_eq!(
            RecentWorkspaces::new(store.directory.clone())
                .list()
                .unwrap(),
            opened
        );

        fs::remove_dir(old).unwrap();
        assert_eq!(store.list().unwrap(), opened);
        assert_eq!(store.forget(&opened[0]).unwrap(), opened[1..]);
    }

    #[test]
    fn recent_updates_preserve_invalid_history_and_reject_competing_writes() {
        let temp = tempfile::tempdir().unwrap();
        let store = RecentWorkspaces::new(temp.path().to_owned());
        let blocker = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(temp.path().join("recent-workspaces.lock"))
            .unwrap();
        blocker.try_lock().unwrap();
        assert_eq!(
            store.record_opened(temp.path()).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(!store.path().exists());
        drop(blocker);
        let corrupt = b"{\"version\":9,\"state\":[]}";
        fs::write(store.path(), corrupt).unwrap();
        assert_eq!(
            store.record_opened(temp.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(store.path()).unwrap(), corrupt);
    }
}
