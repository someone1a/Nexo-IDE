//! Local Git port. Blocking calls belong on a worker. Display paths are not commands.
use crate::WorkspaceId;
use std::{path::PathBuf, sync::atomic::AtomicBool};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub workspace: WorkspaceId,
    pub generation: u64,
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflict,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub previous_path: Option<PathBuf>,
    pub staged: Option<Change>,
    pub unstaged: Option<Change>,
}

#[derive(Debug)]
pub struct Status {
    pub snapshot: Snapshot,
    pub entries: Vec<Entry>,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Index,
    Worktree,
}

/// Bound to the provider's exact ordered status snapshot, never a UI sort order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub snapshot: Snapshot,
    pub entry: usize,
    pub side: Side,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Diff {
    Text { patch: String, truncated: bool },
    Binary,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Unavailable,
    OutsideWorkspace,
    Stale,
    InvalidSelection,
    InvalidMessage,
    Conflict,
    Incomplete,
    Cancelled,
    Busy,
    Failed,
    OutcomeUnknown,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Stage(Target),
    Unstage(Target),
    Commit { snapshot: Snapshot, message: String },
}

/// Construct only in response to an explicit user action. The provider must
/// independently revalidate the snapshot, selection and filesystem before writing.
#[derive(Debug, PartialEq, Eq)]
pub struct Confirmed(Action);
impl Confirmed {
    pub fn action(&self) -> &Action {
        &self.0
    }
}
impl Status {
    pub fn target(&self, entry: usize, side: Side) -> Result<Target, Error> {
        let item = self.entries.get(entry).ok_or(Error::InvalidSelection)?;
        let change = match side {
            Side::Index => item.staged,
            Side::Worktree => item.unstaged,
        };
        change.ok_or(Error::InvalidSelection)?;
        Ok(Target {
            snapshot: self.snapshot,
            entry,
            side,
        })
    }

    pub fn confirm_selection(&self, target: Target) -> Result<Confirmed, Error> {
        if self.snapshot != target.snapshot {
            return Err(Error::Stale);
        }
        self.target(target.entry, target.side)?;
        let item = &self.entries[target.entry];
        if [item.staged, item.unstaged].contains(&Some(Change::Conflict)) {
            return Err(Error::Conflict);
        }
        Ok(Confirmed(match target.side {
            Side::Index => Action::Unstage(target),
            Side::Worktree => Action::Stage(target),
        }))
    }

    /// Commit only the reviewed index, never all tracked or untracked files.
    pub fn confirm_commit(&self, message: String) -> Result<Confirmed, Error> {
        if self.truncated {
            return Err(Error::Incomplete);
        }
        if message.trim().is_empty() || message.contains('\0') || message.len() > 65536 {
            return Err(Error::InvalidMessage);
        }
        if self
            .entries
            .iter()
            .any(|e| [e.staged, e.unstaged].contains(&Some(Change::Conflict)))
        {
            return Err(Error::Conflict);
        }
        if !self.entries.iter().any(|e| e.staged.is_some()) {
            return Err(Error::InvalidSelection);
        }
        Ok(Confirmed(Action::Commit {
            snapshot: self.snapshot,
            message,
        }))
    }
}

pub trait GitService: Send + Sync {
    fn status(&self, workspace: WorkspaceId, cancel: &AtomicBool) -> Result<Status, Error>;
    fn diff(&self, target: Target, cancel: &AtomicBool) -> Result<Diff, Error>;
    /// Consume one confirmation. Refresh status even on an ambiguous result.
    fn apply(&self, confirmation: Confirmed) -> Result<(), Error>;
}

#[cfg(test)]
mod tests {
    use super::*;
    fn status() -> Status {
        Status {
            snapshot: Snapshot {
                workspace: WorkspaceId(1),
                generation: 1,
                revision: 2,
            },
            entries: vec![Entry {
                path: "-literal name.ts".into(),
                previous_path: None,
                staged: Some(Change::Added),
                unstaged: Some(Change::Modified),
            }],
            truncated: false,
        }
    }
    #[test]
    fn staged_and_unstaged_are_independent() {
        let s = status();
        let work = s.target(0, Side::Worktree).unwrap();
        let index = s.target(0, Side::Index).unwrap();
        assert_eq!(
            s.confirm_selection(work).unwrap().action(),
            &Action::Stage(work)
        );
        assert_eq!(
            s.confirm_selection(index).unwrap().action(),
            &Action::Unstage(index)
        );
        assert_eq!(s.target(1, Side::Index), Err(Error::InvalidSelection));
    }
    #[test]
    fn rejects_old_and_conflicting_selections() {
        let mut s = status();
        let target = s.target(0, Side::Index).unwrap();
        s.snapshot.generation += 1;
        assert_eq!(s.confirm_selection(target), Err(Error::Stale));
        s.entries[0].unstaged = Some(Change::Conflict);
        assert_eq!(
            s.confirm_selection(s.target(0, Side::Index).unwrap()),
            Err(Error::Conflict)
        );
        assert_eq!(s.confirm_commit("test".into()), Err(Error::Conflict));
    }
    #[test]
    fn commit_requires_complete_index_and_valid_message() {
        let mut s = status();
        for m in ["  ", "x\0y"] {
            assert_eq!(s.confirm_commit(m.into()), Err(Error::InvalidMessage));
        }
        assert!(matches!(
            s.confirm_commit("ok".into()).unwrap().action(),
            Action::Commit { .. }
        ));
        s.truncated = true;
        assert_eq!(s.confirm_commit("ok".into()), Err(Error::Incomplete));
        s.truncated = false;
        s.entries[0].staged = None;
        assert_eq!(s.confirm_commit("ok".into()), Err(Error::InvalidSelection));
        assert_eq!(s.target(0, Side::Index), Err(Error::InvalidSelection));
    }
}
