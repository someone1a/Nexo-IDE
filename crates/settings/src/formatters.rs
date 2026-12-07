//! Records created after explicit consent. Stored separately from sessions.

use std::{
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Installation {
    Prettier {
        node: PathBuf,
        cli: PathBuf,
        package: PathBuf,
    },
    Biome {
        executable: PathBuf,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    pub installation: Installation,
    pub version: String,
    pub sha256: [u8; 32],
}

#[derive(Clone, Copy)]
pub enum Slot {
    Prettier,
    Biome,
}

pub fn load(directory: &Path, slot: Slot) -> io::Result<Option<Approval>> {
    match super::read_versioned(&path(directory, slot)) {
        Ok(record) => Ok(Some(record)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn save(directory: &Path, record: &Approval) -> io::Result<()> {
    let slot = match record.installation {
        Installation::Prettier { .. } => Slot::Prettier,
        Installation::Biome { .. } => Slot::Biome,
    };
    super::save_versioned(&path(directory, slot), record)
}

fn path(directory: &Path, slot: Slot) -> PathBuf {
    directory.join(match slot {
        Slot::Prettier => "formatter-prettier.json",
        Slot::Biome => "formatter-biome.json",
    })
}
