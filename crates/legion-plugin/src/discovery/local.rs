//! Bounded local filesystem access. Elevated callers must impersonate the desktop user.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Component, Path, PathBuf, Prefix},
};

use legion_trust::{
    MAX_FILE_SIZE, MAX_FILES, MAX_UNPACKED_SIZE, is_package_path, is_reparse_point,
};
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
    },
    System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
};

use super::Files;

pub fn normalize(path: &str) -> Option<PathBuf> {
    if path.len() > 4096 || path.contains(['\0', '*', '?', '<', '>', '|', '"']) {
        return None;
    }
    let normalized = path.replace('/', "\\");
    let (drive, suffix) = normalized.split_at_checked(3)?;
    if !drive.as_bytes()[0].is_ascii_alphabetic()
        || drive.as_bytes()[1..] != *b":\\"
        || suffix.split('\\').any(|part| {
            matches!(part, "." | "..")
                || part.ends_with([' ', '.'])
                || part.bytes().any(|byte| byte < b' ' || byte == b':')
        })
    {
        return None;
    }
    Some(PathBuf::from(normalized.to_lowercase()))
}

pub fn is_within(path: &Path, root: &Path) -> bool {
    path == root || path.strip_prefix(root).is_ok()
}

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

pub fn read(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let handles = lock_path(path, false)?;
    let file = handles
        .last()
        .ok_or_else(|| invalid("file has no handle"))?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid("file exceeds the read budget"));
    }
    Ok(bytes)
}

pub struct PackageFiles {
    pub metadata: Option<Vec<u8>>,
    pub signature: Option<Vec<u8>>,
    pub contents: Files,
}

pub fn read_package(path: &Path) -> io::Result<PackageFiles> {
    let _root = lock_path(path, true)?;
    let mut result = PackageFiles {
        metadata: None,
        signature: None,
        contents: Files::new(),
    };
    let mut budget = MAX_FILES;
    let mut total = MAX_UNPACKED_SIZE;
    read_tree(path, path, &mut result, &mut budget, &mut total)?;
    Ok(result)
}

fn read_tree(
    root: &Path,
    directory: &Path,
    result: &mut PackageFiles,
    nodes: &mut usize,
    bytes: &mut usize,
) -> io::Result<()> {
    let _parents = lock_path(directory, true)?;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            *nodes = nodes
                .checked_sub(1)
                .ok_or_else(|| invalid("package entry limit exceeded"))?;
            let previous = result.contents.len();
            read_tree(root, &path, result, nodes, bytes)?;
            if previous == result.contents.len() {
                return Err(invalid("unexpected empty package directory"));
            }
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| invalid("package path escaped root"))?;
        let name = relative
            .to_str()
            .ok_or_else(|| invalid("package path is not Unicode"))?
            .replace('\\', "/");
        match name.as_str() {
            "package.json" => result.metadata = Some(read(&path, MAX_FILE_SIZE)?),
            "package.sig" => result.signature = Some(read(&path, 64)?),
            _ if is_package_path(&name) => {
                if result.contents.len() == MAX_FILES {
                    return Err(invalid("package file count exceeded"));
                }
                let content = read(&path, MAX_FILE_SIZE.min(*bytes))?;
                *bytes -= content.len();
                result.contents.insert(name, content);
            }
            _ => return Err(invalid("unexpected plugin file")),
        }
    }
    Ok(())
}
