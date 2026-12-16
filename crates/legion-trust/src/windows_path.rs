use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Component, Path, Prefix},
};

use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
    },
    System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
};

use super::is_reparse_point;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

// Hold each parent handle without FILE_SHARE_DELETE so directory components cannot
// be renamed during inspection. The last component is opened without following reparses.
pub fn lock_path(path: &Path, directory: bool) -> io::Result<Vec<File>> {
    let mut prefix = path.components();
    if !matches!(prefix.next(), Some(Component::Prefix(item)) if matches!(item.kind(), Prefix::Disk(_)))
        || !matches!(prefix.next(), Some(Component::RootDir))
    {
        return Err(invalid("expected a path on a local drive"));
    }
    if !prefix.all(|part| matches!(part, Component::Normal(_))) {
        return Err(invalid("invalid path component"));
    }
    let mut handles = Vec::new();
    let parts: Vec<_> = path.ancestors().filter(|part| part.has_root()).collect();
    let drive: Vec<_> = parts
        .last()
        .ok_or_else(|| invalid("path has no drive root"))?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    if !matches!(
        unsafe { GetDriveTypeW(drive.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE
    ) {
        return Err(invalid("expected a fixed or removable local drive"));
    }
    for part in parts.into_iter().rev() {
        let is_dir = part != path || directory;
        let mut options = OpenOptions::new();
        if is_dir {
            // FILE_READ_ATTRIBUTES is sufficient to check a parent directory.
            options.access_mode(FILE_READ_ATTRIBUTES);
        } else {
            options.read(true);
        }
        let handle = options
            .share_mode(FILE_SHARE_READ | if is_dir { FILE_SHARE_WRITE } else { 0 })
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(part)?;
        let metadata = handle.metadata()?;
        if is_reparse_point(&metadata)
            || if is_dir {
                !metadata.is_dir()
            } else {
                !metadata.is_file()
            }
        {
            return Err(invalid(
                "path contains a reparse point or an unexpected file type",
            ));
        }
        handles.push(handle);
    }
    Ok(handles)
}
