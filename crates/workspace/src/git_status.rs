//! Decoder for git status --porcelain=v2 -z --untracked-files=all.
use nexo_contracts::git::{Change, Entry, Error, Snapshot, Status};
use std::collections::HashSet;
use std::path::PathBuf;

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

/// Decode a complete response. The returned paths are observations and must
/// still be checked against the workspace before any operation.
pub fn decode(input: &[u8], snapshot: Snapshot) -> Result<Status, Error> {
    if input.len() > MAX_BYTES {
        return Err(Error::Incomplete);
    }
    let input = std::str::from_utf8(input).map_err(|_| Error::Incomplete)?;
    let mut status = Status {
        snapshot,
        entries: Vec::new(),
        truncated: false,
    };
    if input.is_empty() {
        return Ok(status);
    }
    let records = input.strip_suffix('\0').ok_or(Error::Incomplete)?;
    let mut records = records.split('\0');
    let mut seen = HashSet::new();
    while let Some(record) = records.next() {
        let (tag, fields) = record.split_once(' ').ok_or(Error::Incomplete)?;
        if matches!(tag, "#" | "!") {
            continue;
        }
        if status.entries.len() == MAX_ENTRIES {
            status.truncated = true;
            break;
        }
        let entry = match tag {
            "1" => tracked(fields, 8, None)?,
            "2" => tracked(fields, 9, Some(records.next().ok_or(Error::Incomplete)?))?,
            "u" => {
                let (xy, path) = record_fields(fields, 10)?;
                if !matches!(xy, "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU") {
                    return Err(Error::Incomplete);
                }
                Entry {
                    path: relative_path(path)?,
                    previous_path: None,
                    staged: Some(Change::Conflict),
                    unstaged: Some(Change::Conflict),
                }
            }
            "?" => Entry {
                path: relative_path(fields)?,
                previous_path: None,
                staged: None,
                unstaged: Some(Change::Untracked),
            },
            _ => return Err(Error::Incomplete),
        };
        if !seen.insert(entry.path.clone()) {
            return Err(Error::Incomplete);
        }
        status.entries.push(entry);
    }
    Ok(status)
}

fn record_fields(fields: &str, count: usize) -> Result<(&str, &str), Error> {
    let mut parts = fields.splitn(count, ' ');
    let xy = parts.next().ok_or(Error::Incomplete)?;
    for _ in 0..count - 2 {
        if parts.next().is_none_or(str::is_empty) {
            return Err(Error::Incomplete);
        }
    }
    Ok((xy, parts.next().ok_or(Error::Incomplete)?))
}

fn tracked(fields: &str, count: usize, previous: Option<&str>) -> Result<Entry, Error> {
    let (xy, path) = record_fields(fields, count)?;
    let [index, worktree] = xy.as_bytes() else {
        return Err(Error::Incomplete);
    };
    let staged = change(*index)?;
    let unstaged = change(*worktree)?;
    let moved = [staged, unstaged]
        .iter()
        .any(|change| matches!(change, Some(Change::Renamed | Change::Copied)));
    if moved != previous.is_some() || (staged.is_none() && unstaged.is_none()) {
        return Err(Error::Incomplete);
    }
    Ok(Entry {
        path: relative_path(path)?,
        previous_path: previous.map(relative_path).transpose()?,
        staged,
        unstaged,
    })
}

fn change(byte: u8) -> Result<Option<Change>, Error> {
    Ok(Some(match byte {
        b'.' => return Ok(None),
        b'A' => Change::Added,
        b'M' => Change::Modified,
        b'D' => Change::Deleted,
        b'R' => Change::Renamed,
        b'C' => Change::Copied,
        b'T' => Change::TypeChanged,
        _ => return Err(Error::Incomplete),
    }))
}

fn relative_path(path: &str) -> Result<PathBuf, Error> {
    if path.contains(['\\', ':'])
        || path
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return Err(Error::OutsideWorkspace);
    }
    Ok(PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_contracts::WorkspaceId;

    const SNAPSHOT: Snapshot = Snapshot {
        workspace: WorkspaceId(3),
        generation: 2,
        revision: 10,
    };

    #[test]
    fn preserves_order_literal_paths_and_independent_changes() {
        let data = concat!(
            "# branch.head main\0",
            "1 AM N... 000000 100644 100644 a b src/-ñ space.ts\0",
            "2 R. N... 100644 100644 100644 b c R100 src/new.ts\0src/old name.ts\0",
            "u UU N... 100644 100644 100644 100644 a b c conflict.ts\0",
            "? src/untracked tab\tfile.ts\0",
            "! ignored.ts\0",
        );
        let status = decode(data.as_bytes(), SNAPSHOT).unwrap();
        assert_eq!(status.snapshot, SNAPSHOT);
        assert!(!status.truncated);
        assert_eq!(status.entries.len(), 4);
        let a = &status.entries[0];
        assert_eq!(a.path, PathBuf::from("src/-ñ space.ts"));
        assert_eq!(
            (a.staged, a.unstaged),
            (Some(Change::Added), Some(Change::Modified))
        );
        assert_eq!(
            status.entries[1].previous_path,
            Some(PathBuf::from("src/old name.ts"))
        );
        assert_eq!(status.entries[1].staged, Some(Change::Renamed));
        assert_eq!(status.entries[2].unstaged, Some(Change::Conflict));
        assert_eq!(
            status.entries[3].path,
            PathBuf::from("src/untracked tab\tfile.ts")
        );
        assert_eq!(status.entries[3].unstaged, Some(Change::Untracked));
        assert_eq!(decode(b"", SNAPSHOT).unwrap().entries.len(), 0);
    }

    #[test]
    fn rejects_incomplete_duplicate_and_unsafe_records() {
        for data in [
            b"? path".as_slice(),
            b"2 R. N... 100644 100644 100644 a b R100 new\0",
            b"1 M. N... missing\0",
            b"1 .. N... 100644 100644 100644 a b unchanged\0",
            b"? exact\0? exact\0",
            b"? \xff\0",
        ] {
            assert!(matches!(decode(data, SNAPSHOT), Err(Error::Incomplete)));
        }
        for path in [
            "../outside",
            "/absolute",
            "C:/file",
            "a/../name",
            "a\\b",
            "name:stream",
        ] {
            let data = format!("? {path}\0");
            assert!(matches!(
                decode(data.as_bytes(), SNAPSHOT),
                Err(Error::OutsideWorkspace)
            ));
        }
    }

    #[test]
    fn bounds_the_snapshot_and_prevents_commit_on_truncation() {
        let mut data = "1 A. N... 000000 100644 100644 a b first\0".to_owned();
        for i in 0..MAX_ENTRIES {
            data.push_str(&format!("? file-{i}\0"));
        }
        let status = decode(data.as_bytes(), SNAPSHOT).unwrap();
        assert_eq!(status.entries.len(), MAX_ENTRIES);
        assert!(status.truncated);
        assert_eq!(
            status.confirm_commit("guardar".into()),
            Err(Error::Incomplete)
        );
        assert!(matches!(
            decode(&vec![0; MAX_BYTES + 1], SNAPSHOT),
            Err(Error::Incomplete)
        ));
    }
}
