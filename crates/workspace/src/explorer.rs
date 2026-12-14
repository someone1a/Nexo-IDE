//! Windows explorer mutations on handles confined to the workspace.

pub mod index;
pub mod live;

use std::ffi::{OsStr, OsString, c_void};
use std::io;
use std::io::Write;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;

use cap_std::fs::{Dir, File, OpenOptions, OpenOptionsExt};
use nexo_contracts::explorer::{
    ExplorerChange, ExplorerDirectoryIdentity, ExplorerEntryKind as Kind, ExplorerEntryStamp,
    ExplorerMutation as Operation, ExplorerMutationError as Error, ExplorerTarget,
};
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_RENAME_INFORMATION,
    FileRenameInformation, NtCreateFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_REPARSE_POINT_ENCOUNTERED, ERROR_STOPPED_ON_SYMLINK, NTSTATUS, OBJ_CASE_INSENSITIVE,
    OBJ_DONT_REPARSE, RtlNtStatusToDosError, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
    FILE_INFO_BY_HANDLE_CLASS, FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO, FileBasicInfo, FileIdInfo,
    FileStandardInfo, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use super::{NEXT_TEMP, WorkspaceFiles};

pub fn is_explorer_recovery_name(name: &OsStr) -> bool {
    name.to_string_lossy()
        .to_ascii_lowercase()
        .starts_with(".nexo-save-")
}

impl WorkspaceFiles {
    pub fn inspect_anchored_explorer_entry(
        &self,
        path: &Path,
    ) -> Result<(Kind, ExplorerEntryStamp, ExplorerDirectoryIdentity), Error> {
        let _guard = self
            .writes
            .lock()
            .map_err(|_| Error::Io(io::ErrorKind::Other))?;
        let (parent, name) = split_entry(path)?;
        let anchors = pin_directory(&self.root, parent)?;
        let directory = anchors.last().unwrap();
        let file = open_entry(directory, name, &options(FILE_READ_ATTRIBUTES))?;
        let (kind, stamp) = stamp(&file)?;
        Ok((kind, stamp, directory_identity(directory)?))
    }
    /// Prepare the parent of a Create operation. An empty path is the root.
    pub fn inspect_explorer_parent(
        &self,
        parent: &Path,
    ) -> Result<ExplorerDirectoryIdentity, Error> {
        let _guard = self
            .writes
            .lock()
            .map_err(|_| Error::Io(io::ErrorKind::Other))?;
        let anchors = pin_directory(&self.root, parent)?;
        directory_identity(anchors.last().unwrap())
    }

    /// Move a prepared entry to an existing, explicitly authorized recovery store.
    ///
    /// The returned directory contains `entry` and a UTF-16 original-path receipt.
    /// The caller must arrange confirmation and protection of open documents.
    pub fn move_explorer_entry_to_recovery(
        &self,
        target: &ExplorerTarget,
        store: &Path,
    ) -> Result<PathBuf, Error> {
        let _guard = self
            .writes
            .lock()
            .map_err(|_| Error::Io(io::ErrorKind::Other))?;
        let (parent, name) = split_entry(&target.path)?;
        let source_anchors = pin_directory(&self.root, parent).map_err(stale_path)?;
        let source_parent = source_anchors.last().unwrap();
        if directory_identity(source_parent)? != target.parent_identity {
            return Err(Error::Conflict);
        }
        let source = checked_source(source_parent, name, target.kind, &target.stamp)?;

        let destination_anchors = pin_local_recovery_store(store)?;
        let destination = destination_anchors.last().unwrap();
        let store_identity = directory_identity(destination)?;
        if store_identity.volume != target.stamp.volume {
            return Err(Error::Io(io::ErrorKind::CrossesDevices));
        }
        let workspace_identity = directory_identity(source_anchors.first().unwrap())?;
        for ancestor in &destination_anchors {
            if directory_identity(ancestor)? == workspace_identity {
                return Err(Error::ProtectedPath);
            }
        }

        let original = normalized_path(&source)?;
        let slot = format!(
            "removed-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        );
        let slot_handle = create_entry(destination, OsStr::new(&slot), Kind::Directory)?;
        let slot_dir = Dir::from_std_file(std::fs::File::from(slot_handle));
        let mut receipt = slot_dir
            .open_with(
                "original-path.txt",
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .share_mode(FILE_SHARE_READ),
            )
            .map_err(map_io)?;
        let encoded: Vec<u8> = std::iter::once(0xFEFFu16)
            .chain(original.as_os_str().encode_wide())
            .flat_map(u16::to_le_bytes)
            .collect();
        receipt.write_all(&encoded).map_err(map_io)?;
        receipt.sync_all().map_err(map_io)?;
        rename_without_replace(&source, &slot_dir, OsStr::new("entry"))?;
        Ok(store.join(slot))
    }

    pub fn mutate_anchored_explorer_entry(
        &self,
        operation: Operation,
        expected_parent: ExplorerDirectoryIdentity,
    ) -> Result<ExplorerChange, Error> {
        let _guard = self
            .writes
            .lock()
            .map_err(|_| Error::Io(io::ErrorKind::Other))?;
        let parent = match &operation {
            Operation::Create { parent, .. } => parent,
            Operation::Rename { target, .. } | Operation::Remove { target } => {
                split_entry(&target.path)?.0
            }
        };
        let anchors = pin_directory(&self.root, parent).map_err(stale_path)?;
        let directory = anchors.last().unwrap();
        if directory_identity(directory)? != expected_parent {
            return Err(Error::Conflict);
        }
        match operation {
            Operation::Create {
                parent, name, kind, ..
            } => {
                validate_name(OsStr::new(&name))?;
                let created = create_entry(directory, OsStr::new(&name), kind)?;
                let directory_identity = if kind == Kind::Directory {
                    directory_identity(&created).ok()
                } else {
                    None
                };
                Ok(ExplorerChange::Created {
                    path: parent.join(name),
                    kind,
                    directory_identity,
                })
            }
            Operation::Rename { target, name } => {
                validate_name(OsStr::new(&name))?;
                let (parent, old_name) = split_entry(&target.path)?;
                let file = checked_source(directory, old_name, target.kind, &target.stamp)?;
                if old_name != OsStr::new(&name) {
                    rename_without_replace(&file, directory, OsStr::new(&name))?;
                }
                Ok(ExplorerChange::Renamed {
                    to: parent.join(name),
                    from: target.path,
                    kind: target.kind,
                })
            }
            Operation::Remove { target } => {
                let (parent, name) = split_entry(&target.path)?;
                let file = checked_source(directory, name, target.kind, &target.stamp)?;
                // Preserve the entire entry with one handle-based operation. In
                // particular, do not enumerate or traverse a directory subtree.
                let recovery = format!(
                    ".nexo-save-removed-{}-{}",
                    std::process::id(),
                    NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
                );
                rename_without_replace(&file, directory, OsStr::new(&recovery))?;
                Ok(ExplorerChange::Removed {
                    recovery: parent.join(recovery),
                    path: target.path,
                    kind: target.kind,
                })
            }
        }
    }
}

fn create_entry(parent: &Dir, name: &OsStr, kind: Kind) -> Result<OwnedHandle, Error> {
    let mut units: Vec<u16> = name.encode_wide().collect();
    let length = (units.len() * size_of::<u16>()) as u16;
    let mut name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: units.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &mut name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        SecurityDescriptor: null_mut(),
        SecurityQualityOfService: null_mut(),
    };
    let create_options = match kind {
        Kind::Directory => FILE_DIRECTORY_FILE,
        Kind::File => FILE_NON_DIRECTORY_FILE,
    };
    let mut handle = null_mut();
    let mut io_status = IO_STATUS_BLOCK::default();
    // SAFETY: all structures live through the call. The name is a validated
    // single component. FILE_CREATE rejects an occupied name atomically.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            FILE_READ_ATTRIBUTES,
            &attributes,
            &mut io_status,
            null(),
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            FILE_CREATE,
            create_options,
            null(),
            0,
        )
    };
    if status < 0 {
        return Err(map_status(status));
    }
    // SAFETY: on success NtCreateFile returns a new owned file handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn split_entry(path: &Path) -> Result<(&Path, &OsStr), Error> {
    let name = path.file_name().ok_or(Error::OutsideWorkspace)?;
    validate_name(name)?;
    Ok((path.parent().ok_or(Error::OutsideWorkspace)?, name))
}

fn validate_name(name: &OsStr) -> Result<(), Error> {
    let name = name.to_str().ok_or(Error::InvalidName)?;
    if is_explorer_recovery_name(OsStr::new(name)) {
        return Err(Error::ProtectedPath);
    }
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name.encode_utf16().count() > 255
        || name
            .chars()
            .any(|ch| ch <= '\u{1f}' || "<>:\"/\\|?*".contains(ch))
    {
        return Err(Error::InvalidName);
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|digit| {
            matches!(
                digit,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    }) {
        return Err(Error::InvalidName);
    }
    Ok(())
}

fn pin_directory(root: &Dir, path: &Path) -> Result<Vec<Dir>, Error> {
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(Error::OutsideWorkspace);
    }
    // Keep every ancestor open without FILE_SHARE_DELETE. A concurrent rename
    // cannot detach a pinned parent while a relative operation is in progress.
    let anchor = root
        .open_with(".", &options(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES))
        .map_err(map_io)?;
    let mut anchors = vec![Dir::from_std_file(anchor.into_std())];
    for name in path.iter() {
        validate_name(name)?;
        let parent = anchors.last().unwrap();
        let file = open_entry(
            parent,
            name,
            &options(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES),
        )?;
        if entry_kind(&file)? != Kind::Directory {
            return Err(Error::UnsupportedEntry);
        }
        anchors.push(Dir::from_std_file(file.into_std()));
    }
    Ok(anchors)
}

fn pin_local_recovery_store(path: &Path) -> Result<Vec<Dir>, Error> {
    let mut components = path.components();
    let drive = match components.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
            _ => return Err(Error::OutsideWorkspace),
        },
        _ => return Err(Error::OutsideWorkspace),
    };
    if components.next() != Some(Component::RootDir) || components.as_path().as_os_str().is_empty()
    {
        return Err(Error::OutsideWorkspace);
    }
    let drive_root = PathBuf::from(format!("{}:\\", char::from(drive)));
    let root = Dir::open_ambient_dir(drive_root, cap_std::ambient_authority()).map_err(map_io)?;
    pin_directory(&root, components.as_path())
}

fn options(access: u32) -> OpenOptions {
    let mut options = OpenOptions::new();
    options
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    options
}

fn open_entry(parent: &Dir, name: &OsStr, options: &OpenOptions) -> Result<File, Error> {
    let file = parent.open_with(name, options).map_err(map_io)?;
    entry_kind(&file)?;
    // Resolve DOS short-name aliases before accepting a visible entry.
    // The handle already pins this object and its ancestors.
    let actual = normalized_name(&file)?;
    if is_explorer_recovery_name(&actual) {
        return Err(Error::ProtectedPath);
    }
    if actual != name {
        return Err(Error::Conflict);
    }
    Ok(file)
}

fn checked_source(
    parent: &Dir,
    name: &OsStr,
    kind: Kind,
    expected: &ExplorerEntryStamp,
) -> Result<File, Error> {
    // Do not share writes or deletion while comparing the source and moving it.
    let file = open_entry(
        parent,
        name,
        options(DELETE | FILE_READ_ATTRIBUTES).share_mode(FILE_SHARE_READ),
    )
    .map_err(stale_path)?;
    if stamp(&file)? != (kind, expected.clone()) {
        return Err(Error::Conflict);
    }
    Ok(file)
}

fn normalized_name(file: &File) -> Result<OsString, Error> {
    normalized_path(file)?
        .file_name()
        .map(OsStr::to_owned)
        .ok_or(Error::OutsideWorkspace)
}

fn normalized_path(file: &File) -> Result<PathBuf, Error> {
    let mut buffer = vec![0; 512];
    loop {
        // SAFETY: the live file owns the handle and the buffer is writable.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                FILE_NAME_NORMALIZED,
            )
        } as usize;
        if length == 0 {
            return Err(map_io(io::Error::last_os_error()));
        }
        if length < buffer.len() {
            return Ok(PathBuf::from(OsString::from_wide(&buffer[..length])));
        }
        buffer.resize(length + 1, 0);
    }
}

fn stale_path(error: Error) -> Error {
    match error {
        Error::NotFound | Error::UnsupportedEntry => Error::Conflict,
        other => other,
    }
}

fn entry_kind(file: &File) -> Result<Kind, Error> {
    let info: FILE_BASIC_INFO = query(file, FileBasicInfo)?;
    if info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Error::OutsideWorkspace);
    }
    Ok(if info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        Kind::Directory
    } else {
        Kind::File
    })
}

fn stamp(file: &File) -> Result<(Kind, ExplorerEntryStamp), Error> {
    let id: FILE_ID_INFO = query(file, FileIdInfo)?;
    let info: FILE_BASIC_INFO = query(file, FileBasicInfo)?;
    let standard: FILE_STANDARD_INFO = query(file, FileStandardInfo)?;
    if standard.DeletePending {
        return Err(Error::Conflict);
    }
    let kind = if standard.Directory {
        Kind::Directory
    } else {
        Kind::File
    };
    Ok((
        kind,
        ExplorerEntryStamp {
            volume: id.VolumeSerialNumber,
            file_id: id.FileId.Identifier,
            created: info.CreationTime,
            modified: info.LastWriteTime,
            changed: info.ChangeTime,
            size: standard.EndOfFile,
        },
    ))
}

fn directory_identity(directory: &impl AsRawHandle) -> Result<ExplorerDirectoryIdentity, Error> {
    let id: FILE_ID_INFO = query(directory, FileIdInfo)?;
    if id.FileId.Identifier == [0; 16] {
        return Err(Error::UnsupportedEntry);
    }
    Ok(ExplorerDirectoryIdentity {
        volume: id.VolumeSerialNumber,
        file_id: id.FileId.Identifier,
    })
}

fn query<T: Default>(
    file: &impl AsRawHandle,
    class: FILE_INFO_BY_HANDLE_CLASS,
) -> Result<T, Error> {
    let mut info = T::default();
    // SAFETY: callers pair the information class with its Windows C struct.
    // The buffer is initialized, writable, and lives through the call.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            class,
            (&mut info as *mut T).cast(),
            size_of::<T>() as u32,
        )
    };
    if ok == 0 {
        Err(map_io(io::Error::last_os_error()))
    } else {
        Ok(info)
    }
}

fn rename_without_replace(file: &File, parent: &Dir, name: &OsStr) -> Result<(), Error> {
    let units: Vec<u16> = name.encode_wide().collect();
    let bytes = units.len() * size_of::<u16>();
    let size = size_of::<FILE_RENAME_INFORMATION>() + bytes;
    let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    let mut io_status = IO_STATUS_BLOCK::default();
    // SAFETY: the allocation has native alignment and covers the header and
    // variable-length name. The zeroed flags disable replacement. The retained
    // directory handle makes the single name relative to this exact parent.
    let status = unsafe {
        (*info).RootDirectory = parent.as_raw_handle();
        (*info).FileNameLength = bytes as u32;
        let destination = buffer
            .as_mut_ptr()
            .cast::<u8>()
            .add(offset_of!(FILE_RENAME_INFORMATION, FileName))
            .cast::<u16>();
        std::ptr::copy_nonoverlapping(units.as_ptr(), destination, units.len());
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut io_status,
            info.cast::<c_void>(),
            size as u32,
            FileRenameInformation,
        )
    };
    if status < 0 {
        Err(map_status(status))
    } else {
        Ok(())
    }
}

fn map_status(status: NTSTATUS) -> Error {
    // SAFETY: RtlNtStatusToDosError translates an NTSTATUS value without pointers.
    let error = unsafe { RtlNtStatusToDosError(status) };
    map_io(io::Error::from_raw_os_error(error as i32))
}

fn map_io(error: io::Error) -> Error {
    match (error.raw_os_error(), error.kind()) {
        (Some(32 | 33), _) => Error::Busy,
        (Some(raw), _)
            if raw as u32 == ERROR_REPARSE_POINT_ENCOUNTERED
                || raw as u32 == ERROR_STOPPED_ON_SYMLINK =>
        {
            Error::OutsideWorkspace
        }
        (_, io::ErrorKind::AlreadyExists) => Error::AlreadyExists,
        (_, io::ErrorKind::NotFound) => Error::NotFound,
        (_, io::ErrorKind::PermissionDenied) => Error::PermissionDenied,
        (_, kind) => Error::Io(kind),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_contracts::explorer::ExplorerTarget;
    use std::fs;

    #[test]
    fn managed_recovery_moves_a_nonempty_tree_and_records_its_original_path() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let store = temp.path().join("recovery");
        fs::create_dir_all(root.join("données/nested")).unwrap();
        fs::create_dir(&store).unwrap();
        fs::write(root.join("données/nested/nota.txt"), b"original\r\n").unwrap();
        fs::write(root.join(".nexo-save-removed-legacy"), b"legacy").unwrap();

        let workspace = WorkspaceFiles::open(&root).unwrap();
        let (source, _) = target(&workspace, "données");
        let stored = workspace
            .move_explorer_entry_to_recovery(&source, &store)
            .unwrap();
        assert_eq!(stored.parent(), Some(store.as_path()));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        assert_eq!(
            fs::read(root.join(".nexo-save-removed-legacy")).unwrap(),
            b"legacy"
        );
        assert_eq!(
            fs::read(stored.join("entry/nested/nota.txt")).unwrap(),
            b"original\r\n"
        );
        let receipt = fs::read(stored.join("original-path.txt")).unwrap();
        assert_eq!(&receipt[..2], &[0xff, 0xfe]);
        let path = String::from_utf16(
            &receipt[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(Path::new(&path).ends_with(Path::new("project/données")));
    }

    #[test]
    fn managed_recovery_rejects_inside_workspace_and_stale_source() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let inside = root.join("recovery");
        let store = temp.path().join("recovery");
        fs::create_dir_all(&inside).unwrap();
        fs::create_dir(&store).unwrap();
        fs::write(root.join("nota.txt"), b"original").unwrap();
        let workspace = WorkspaceFiles::open(&root).unwrap();
        let (source, _) = target(&workspace, "nota.txt");
        assert_eq!(
            workspace.move_explorer_entry_to_recovery(&source, &inside),
            Err(Error::ProtectedPath)
        );
        assert_eq!(
            workspace.move_explorer_entry_to_recovery(&source, &root),
            Err(Error::ProtectedPath)
        );
        fs::write(root.join("nota.txt"), b"changed").unwrap();
        assert_eq!(
            workspace.move_explorer_entry_to_recovery(&source, &store),
            Err(Error::Conflict)
        );
        assert_eq!(fs::read(root.join("nota.txt")).unwrap(), b"changed");
        assert_eq!(fs::read_dir(&inside).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&store).unwrap().count(), 0);
    }

    fn target(
        workspace: &WorkspaceFiles,
        path: &str,
    ) -> (ExplorerTarget, ExplorerDirectoryIdentity) {
        let path = PathBuf::from(path);
        let (kind, stamp, parent) = workspace.inspect_anchored_explorer_entry(&path).unwrap();
        (
            ExplorerTarget {
                workspace: nexo_contracts::WorkspaceId(1),
                parent_identity: parent,
                path,
                kind,
                stamp,
            },
            parent,
        )
    }

    fn create(parent: &str, name: &str, parent_identity: ExplorerDirectoryIdentity) -> Operation {
        Operation::Create {
            parent: parent.into(),
            parent_identity,
            name: name.into(),
            kind: Kind::File,
        }
    }

    #[test]
    fn rejects_parent_substitution_even_with_same_file_id() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::create_dir(root.join("other")).unwrap();
        fs::write(root.join("src/nota.txt"), "original").unwrap();
        fs::hard_link(root.join("src/nota.txt"), root.join("other/nota.txt")).unwrap();
        let workspace = WorkspaceFiles::open(root).unwrap();
        let (source, parent) = target(&workspace, "src/nota.txt");

        fs::rename(root.join("src"), root.join("original")).unwrap();
        fs::rename(root.join("other"), root.join("src")).unwrap();
        let (replacement, new_parent) = target(&workspace, "src/nota.txt");
        assert_eq!(replacement.stamp, source.stamp);
        assert_ne!(new_parent, parent);
        for operation in [
            Operation::Rename {
                target: source.clone(),
                name: "changed.txt".into(),
            },
            Operation::Remove { target: source },
            create("src", "new.txt", parent),
        ] {
            assert_eq!(
                workspace.mutate_anchored_explorer_entry(operation, parent),
                Err(Error::Conflict)
            );
        }
        for directory in ["src", "original"] {
            assert_eq!(fs::read_dir(root.join(directory)).unwrap().count(), 1);
            assert_eq!(
                fs::read(root.join(directory).join("nota.txt")).unwrap(),
                b"original"
            );
        }
    }

    #[test]
    fn rejects_external_parent_case_change_without_touching_entries() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/nota.txt"), "original").unwrap();
        let workspace = WorkspaceFiles::open(root).unwrap();
        let (source, parent) = target(&workspace, "src/nota.txt");

        fs::rename(root.join("src"), root.join("temporary")).unwrap();
        fs::rename(root.join("temporary"), root.join("SRC")).unwrap();
        let (_, current_parent) = target(&workspace, "SRC/nota.txt");
        assert_eq!(current_parent, parent);
        for operation in [
            Operation::Rename {
                target: source.clone(),
                name: "changed.txt".into(),
            },
            Operation::Remove { target: source },
            create("src", "new.txt", parent),
        ] {
            assert_eq!(
                workspace.mutate_anchored_explorer_entry(operation, parent),
                Err(Error::Conflict)
            );
        }
        assert_eq!(
            fs::read_dir(root)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .file_name(),
            "SRC"
        );
        assert_eq!(fs::read_dir(root.join("SRC")).unwrap().count(), 1);
        assert_eq!(fs::read(root.join("SRC/nota.txt")).unwrap(), b"original");
    }

    #[test]
    fn anchored_create_and_rename_never_replace_an_occupied_name() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("occupied.txt"), "destination").unwrap();
        let workspace = WorkspaceFiles::open(root).unwrap();
        let parent = workspace.inspect_explorer_parent(Path::new("")).unwrap();
        workspace
            .mutate_anchored_explorer_entry(create("", "source.txt", parent), parent)
            .unwrap();
        fs::write(root.join("source.txt"), "source").unwrap();
        let (source, _) = target(&workspace, "source.txt");
        for operation in [
            create("", "occupied.txt", parent),
            Operation::Rename {
                target: source,
                name: "occupied.txt".into(),
            },
        ] {
            assert_eq!(
                workspace.mutate_anchored_explorer_entry(operation, parent),
                Err(Error::AlreadyExists)
            );
        }
        assert_eq!(fs::read(root.join("source.txt")).unwrap(), b"source");
        assert_eq!(fs::read(root.join("occupied.txt")).unwrap(), b"destination");
    }
}
