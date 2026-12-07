//! Persist explicitly chosen provider installations and verify them before use.

use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use nexo_contracts::formatter::{
    FormatError, FormatJob, FormatProviderId, FormatRequest, FormatResult, FormatterApproval,
    FormatterInstallation, FormatterService,
};
use nexo_settings::formatters::{self, Slot};
pub use nexo_settings::formatters::{Approval, Installation};
use sha2::{Digest, Sha256};

use crate::{ApprovedProvider, FormatTicket, Formatter, trusted_path};

const MAX_BUNDLE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_BUNDLE_ENTRIES: usize = 4096;

pub struct LocalFormatterService {
    formatter: Formatter,
    approvals: PathBuf,
}

impl LocalFormatterService {
    pub fn new(runtime: PathBuf, approvals: PathBuf) -> Self {
        Self {
            formatter: Formatter::new(runtime),
            approvals,
        }
    }

    /// Inspect for a consent dialog. Version comes from the selected artifact's metadata.
    /// Call on a worker. This does not start either provider.
    pub fn inspect(
        installation: Installation,
        version: String,
        workspace: Option<&Path>,
    ) -> Result<Approval, FormatError> {
        if version.trim().is_empty() || version.len() > 128 {
            return Err(FormatError::ApprovalRequired);
        }
        let workspace = workspace.map(fs::canonicalize).transpose()?;
        let (_, sha256) = verify_installation(&installation, workspace.as_deref())?;
        Ok(Approval {
            installation,
            version,
            sha256,
        })
    }

    /// Save only after the user confirms the inspected version, paths and fingerprint.
    pub fn approve(&self, record: &Approval, workspace: Option<&Path>) -> Result<(), FormatError> {
        let current = Self::inspect(
            record.installation.clone(),
            record.version.clone(),
            workspace,
        )?;
        if current != *record {
            return Err(FormatError::ApprovalRequired);
        }
        formatters::save(&self.approvals, record)?;
        Ok(())
    }
}

impl FormatterService for LocalFormatterService {
    fn inspect(
        &self,
        installation: FormatterInstallation,
        version: String,
        workspace: Option<&Path>,
    ) -> Result<FormatterApproval, FormatError> {
        let record = Self::inspect(stored_installation(&installation), version, workspace)?;
        Ok(FormatterApproval {
            installation,
            version: record.version,
            sha256: record.sha256,
        })
    }

    fn approve(
        &self,
        approval: &FormatterApproval,
        workspace: Option<&Path>,
    ) -> Result<(), FormatError> {
        Self::approve(
            self,
            &Approval {
                installation: stored_installation(&approval.installation),
                version: approval.version.clone(),
                sha256: approval.sha256,
            },
            workspace,
        )
    }

    fn submit(
        &self,
        provider: FormatProviderId,
        request: FormatRequest,
    ) -> Result<Box<dyn FormatJob>, FormatError> {
        let directory = self.approvals.clone();
        let ticket = self.formatter.submit_with(request, move |request| {
            let slot = match provider {
                FormatProviderId::Prettier => Slot::Prettier,
                FormatProviderId::Biome => Slot::Biome,
            };
            let record =
                formatters::load(&directory, slot)?.ok_or(FormatError::ApprovalRequired)?;
            if !matches!(
                (slot, &record.installation),
                (Slot::Prettier, Installation::Prettier { .. })
                    | (Slot::Biome, Installation::Biome { .. })
            ) {
                return Err(FormatError::ApprovalRequired);
            }
            let workspace = request
                .workspace_root
                .as_deref()
                .map(fs::canonicalize)
                .transpose()?;
            let (installation, hash) =
                verify_installation(&record.installation, workspace.as_deref())?;
            if hash != record.sha256 {
                return Err(FormatError::ApprovalRequired);
            }
            Ok(installation)
        })?;
        Ok(Box::new(ticket))
    }
}

fn stored_installation(installation: &FormatterInstallation) -> Installation {
    match installation {
        FormatterInstallation::Prettier { node, cli, package } => Installation::Prettier {
            node: node.clone(),
            cli: cli.clone(),
            package: package.clone(),
        },
        FormatterInstallation::Biome { executable } => Installation::Biome {
            executable: executable.clone(),
        },
    }
}

impl FormatJob for FormatTicket {
    fn wait(self: Box<Self>) -> Result<FormatResult, FormatError> {
        self.recv().map_err(|_| FormatError::Cancelled)?
    }
}

fn verify_installation(
    installation: &Installation,
    workspace: Option<&Path>,
) -> Result<(ApprovedProvider, [u8; 32]), FormatError> {
    let mut fingerprint = Fingerprint::default();
    let provider = match installation {
        Installation::Biome { executable } => {
            let executable = trusted_path(executable, workspace)?;
            fingerprint.file(&executable, &executable)?;
            ApprovedProvider::Biome { executable }
        }
        Installation::Prettier { node, cli, package } => {
            let node = trusted_path(node, workspace)?;
            let cli = trusted_path(cli, workspace)?;
            let package = trusted_path(package, workspace)?;
            if !cli.starts_with(&package) || cli == package {
                return Err(FormatError::UntrustedLocation);
            }
            fingerprint.file(&node, &node)?;
            fingerprint.tree(&package)?;
            fingerprint.name(&cli)?;
            ApprovedProvider::Prettier { node, cli }
        }
    };
    Ok((provider, fingerprint.digest.finalize().into()))
}

#[derive(Default)]
struct Fingerprint {
    digest: Sha256,
    bytes: u64,
    entries: usize,
}

impl Fingerprint {
    fn name(&mut self, path: &Path) -> Result<(), FormatError> {
        let text = path.to_str().ok_or(FormatError::UntrustedLocation)?;
        self.digest.update((text.len() as u64).to_le_bytes());
        self.digest.update(text.as_bytes());
        Ok(())
    }

    fn file(&mut self, path: &Path, name: &Path) -> Result<(), FormatError> {
        let meta = plain_metadata(path)?;
        if !meta.is_file() {
            return Err(FormatError::UntrustedLocation);
        }
        self.digest.update(b"file");
        self.name(name)?;
        let remaining = MAX_BUNDLE_BYTES - self.bytes;
        if meta.len() > remaining {
            return Err(FormatError::Limit);
        }
        self.digest.update(meta.len().to_le_bytes());
        let copied = io::copy(
            &mut fs::File::open(path)?.take(remaining + 1),
            &mut self.digest,
        )?;
        if copied != meta.len() {
            return Err(FormatError::ApprovalRequired);
        }
        self.bytes += copied;
        Ok(())
    }

    fn tree(&mut self, root: &Path) -> Result<(), FormatError> {
        self.name(root)?;
        if !plain_metadata(root)?.is_dir() {
            return Err(FormatError::UntrustedLocation);
        }
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            let mut children = Vec::new();
            for child in fs::read_dir(directory)? {
                self.entries += 1;
                if self.entries > MAX_BUNDLE_ENTRIES {
                    return Err(FormatError::Limit);
                }
                children.push(child?.path());
            }
            children.sort();
            for path in children {
                let name = path
                    .strip_prefix(root)
                    .map_err(|_| FormatError::UntrustedLocation)?;
                if plain_metadata(&path)?.is_dir() {
                    self.digest.update(b"directory");
                    self.name(name)?;
                    pending.push(path);
                } else {
                    self.file(&path, name)?;
                }
            }
        }
        Ok(())
    }
}

fn plain_metadata(path: &Path) -> Result<fs::Metadata, FormatError> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(FormatError::UntrustedLocation);
        }
    }
    if metadata.file_type().is_symlink() {
        return Err(FormatError::UntrustedLocation);
    }
    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_contracts::{
        DocumentId, Revision,
        formatter::{FormatLanguage, FormatVersion},
    };

    #[test]
    fn biome_approval_rejects_a_changed_fingerprint() {
        let temp = tempfile::tempdir().unwrap();
        let executable = temp.path().join("biome.exe");
        fs::write(&executable, "never executable").unwrap();
        let approvals = temp.path().join("approvals");
        let local = LocalFormatterService::new(temp.path().join("runtime"), approvals.clone());
        let service: &dyn FormatterService = &local;
        let record = service
            .inspect(
                FormatterInstallation::Biome { executable },
                "2.0.0".into(),
                None,
            )
            .unwrap();
        let mut altered = record.clone();
        altered.sha256[0] ^= 1;
        assert_eq!(
            service.approve(&altered, None),
            Err(FormatError::ApprovalRequired)
        );
        assert!(!approvals.exists());
        service.approve(&record, None).unwrap();
        assert!(formatters::load(&approvals, Slot::Biome).unwrap().is_some());
    }

    #[test]
    fn rejects_changed_prettier_package_before_starting_node() {
        let temp = tempfile::tempdir().unwrap();
        let package = temp.path().join("prettier");
        fs::create_dir(&package).unwrap();
        let node = temp.path().join("node.exe");
        let cli = package.join("prettier.cjs");
        let plugin = package.join("builtin.cjs");
        fs::write(&node, "never executable").unwrap();
        fs::write(&cli, "entry").unwrap();
        fs::write(&plugin, "built-in").unwrap();
        let local =
            LocalFormatterService::new(temp.path().join("runtime"), temp.path().join("approvals"));
        let service: &dyn FormatterService = &local;
        let record = service
            .inspect(
                FormatterInstallation::Prettier { node, cli, package },
                "3.6.2".into(),
                None,
            )
            .unwrap();
        let approvals = temp.path().join("approvals");
        assert!(!approvals.exists(), "inspection must not grant approval");
        service.approve(&record, None).unwrap();
        let stored = formatters::load(&approvals, Slot::Prettier)
            .unwrap()
            .unwrap();
        assert_eq!(stored.version, record.version);
        assert_eq!(stored.sha256, record.sha256);
        fs::write(plugin, "modified").unwrap();
        let ticket = service
            .submit(
                FormatProviderId::Prettier,
                FormatRequest {
                    version: FormatVersion {
                        workspace: None,
                        document: DocumentId(1),
                        generation: 1,
                        revision: Revision(0),
                        request_id: 1,
                    },
                    language: FormatLanguage::Html,
                    workspace_root: None,
                    text: "<p>x</p>".into(),
                },
            )
            .unwrap();
        assert_eq!(ticket.wait().unwrap_err(), FormatError::ApprovalRequired);
        assert_eq!(
            service.approve(&record, None),
            Err(FormatError::ApprovalRequired)
        );
        assert_eq!(
            formatters::load(&approvals, Slot::Prettier).unwrap(),
            Some(stored)
        );
    }
}
