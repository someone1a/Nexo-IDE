//! Pure UI state and background snapshot helpers for Recent Projects on the Welcome screen
//! (`A-025`), consuming `nexo_contracts::recent::RecentWorkspaceService` off the GPUI thread.

use std::io;
use std::path::{Path, PathBuf};

use nexo_contracts::recent::RecentWorkspaceService;

/// Maximum entries rendered in the welcome recent-projects card.
pub const MAX_VISIBLE_RECENT_WORKSPACES: usize = 20;

/// UI entry hydrated off the GPUI thread with availability status.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecentWorkspaceItem {
    pub path: PathBuf,
    pub name: String,
    pub display_path: String,
    pub available: bool,
}

impl RecentWorkspaceItem {
    pub fn from_path_with_availability(path: PathBuf, available: bool) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| path.display().to_string());
        let display_path = path.display().to_string();
        Self {
            path,
            name,
            display_path,
            available,
        }
    }
}

/// Worker helper: fetches newest-first paths and inspects directory existence off the UI thread.
pub fn fetch_recent_workspaces(
    service: &dyn RecentWorkspaceService,
) -> io::Result<Vec<RecentWorkspaceItem>> {
    let paths = service.list()?;
    Ok(hydrate_recent_items(paths, |p| p.is_dir()))
}

/// Worker helper: forgets `path` and re-hydrates the updated recent list off the UI thread.
pub fn forget_recent_workspace(
    service: &dyn RecentWorkspaceService,
    path: &Path,
) -> io::Result<Vec<RecentWorkspaceItem>> {
    let paths = service.forget(path)?;
    Ok(hydrate_recent_items(paths, |p| p.is_dir()))
}

pub fn hydrate_recent_items(
    paths: Vec<PathBuf>,
    check_available: impl Fn(&Path) -> bool,
) -> Vec<RecentWorkspaceItem> {
    paths
        .into_iter()
        .take(MAX_VISIBLE_RECENT_WORKSPACES)
        .map(|p| {
            let available = check_available(&p);
            RecentWorkspaceItem::from_path_with_availability(p, available)
        })
        .collect()
}

/// Sequence-guarded UI state for the recent-projects list and keyboard selection.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecentWorkspacesState {
    pub seq: u64,
    pub loading: bool,
    pub items: Vec<RecentWorkspaceItem>,
    pub selected_idx: usize,
    pub error: Option<String>,
}

impl RecentWorkspacesState {
    pub fn begin_request(&mut self) -> u64 {
        self.seq = self.seq.wrapping_add(1).max(1);
        self.loading = true;
        self.error = None;
        self.seq
    }

    pub fn accept_result(
        &mut self,
        seq: u64,
        result: Result<Vec<RecentWorkspaceItem>, String>,
    ) -> bool {
        if seq != self.seq {
            return false;
        }
        self.loading = false;
        match result {
            Ok(items) => {
                self.items = items;
                self.error = None;
                if self.items.is_empty() {
                    self.selected_idx = 0;
                } else {
                    self.selected_idx = self.selected_idx.min(self.items.len() - 1);
                }
            }
            Err(err) => {
                self.error = Some(err);
            }
        }
        true
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.items.is_empty() {
            self.selected_idx = 0;
            return;
        }
        let max_idx = self.items.len() as isize - 1;
        let next = (self.selected_idx as isize + delta).clamp(0, max_idx) as usize;
        self.selected_idx = next;
    }

    pub fn selected_item(&self) -> Option<&RecentWorkspaceItem> {
        self.items.get(self.selected_idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MockRecentService {
        entries: Mutex<Vec<PathBuf>>,
    }

    impl RecentWorkspaceService for MockRecentService {
        fn list(&self) -> io::Result<Vec<PathBuf>> {
            Ok(self.entries.lock().unwrap().clone())
        }
        fn forget(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
            let mut guard = self.entries.lock().unwrap();
            guard.retain(|p| p != path);
            Ok(guard.clone())
        }
    }

    #[test]
    fn hydrates_newest_first_marks_missing_and_forgets_cleanly() {
        let dir = std::env::temp_dir().join("nexo-recent-test-existing");
        std::fs::create_dir_all(&dir).unwrap();
        let missing = std::env::temp_dir().join("nexo-recent-test-missing-999999");
        let _ = std::fs::remove_dir_all(&missing);

        let svc = MockRecentService {
            entries: Mutex::new(vec![dir.clone(), missing.clone()]),
        };
        let items = fetch_recent_workspaces(&svc).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].path, dir);
        assert!(items[0].available);
        assert_eq!(items[1].path, missing);
        assert!(!items[1].available);

        let after_forget = forget_recent_workspace(&svc, &missing).unwrap();
        assert_eq!(after_forget.len(), 1);
        assert_eq!(after_forget[0].path, dir);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_discards_stale_responses_and_clamps_keyboard_selection() {
        let mut state = RecentWorkspacesState::default();
        let s1 = state.begin_request();
        let s2 = state.begin_request();
        assert!(!state.accept_result(s1, Ok(Vec::new())));
        assert!(state.accept_result(
            s2,
            Ok(vec![
                RecentWorkspaceItem::from_path_with_availability(PathBuf::from("/a"), true),
                RecentWorkspaceItem::from_path_with_availability(PathBuf::from("/b"), false),
            ])
        ));
        state.move_selection(10);
        assert_eq!(state.selected_idx, 1);
        state.move_selection(-5);
        assert_eq!(state.selected_idx, 0);
    }
}
