//! Local preferences and session state.

pub mod formatters;
pub mod recent;

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;
const MAX_STATE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Preferences {
    pub theme: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Session {
    pub tabs: Vec<PathBuf>,
    pub active_tab: Option<usize>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct State {
    pub preferences: Preferences,
    pub session: Session,
}

#[derive(Deserialize, Serialize)]
struct StoredState<T> {
    version: u32,
    state: T,
}

/// Missing state uses defaults. Invalid or inaccessible state adds a diagnostic.
pub fn load(path: &Path) -> (State, Option<io::Error>) {
    match read_versioned(path) {
        Ok(state) => (state, None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (State::default(), None),
        Err(error) => (State::default(), Some(error)),
    }
}

fn read_versioned<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_STATE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_STATE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session exceeds size limit",
        ));
    }
    let stored: StoredState<T> = serde_json::from_slice(&bytes)?;
    if stored.version != VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported session version",
        ));
    }
    Ok(stored.state)
}

/// Save app-owned JSON through a synchronized temporary file beside the destination.
pub fn save(path: &Path, state: &State) -> io::Result<()> {
    save_versioned(path, state)
}

fn save_versioned(path: &Path, state: &impl Serialize) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let bytes = serde_json::to_vec(&StoredState {
        version: VERSION,
        state,
    })?;
    if bytes.len() as u64 > MAX_STATE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session exceeds size limit",
        ));
    }
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_preferences_and_tab_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let state = State {
            preferences: Preferences {
                theme: Some("nexo-daylight".into()),
            },
            session: Session {
                tabs: vec!["α.rs".into(), "b.rs".into()],
                active_tab: Some(1),
            },
        };
        save(&path, &State::default()).unwrap();
        save(&path, &state).unwrap();
        let (loaded, error) = load(&path);
        assert_eq!(loaded, state);
        assert!(error.is_none());
    }

    #[test]
    fn corrupt_or_future_data_falls_back_and_is_left_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        assert!(load(&path).1.is_none());
        for source in ["{", r#"{"version":2,"state":{}}"#] {
            fs::write(&path, source).unwrap();
            let (loaded, error) = load(&path);
            assert_eq!(loaded, State::default());
            assert!(error.is_some());
            assert_eq!(fs::read_to_string(&path).unwrap(), source);
        }
    }
}
