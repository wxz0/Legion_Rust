use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    ptr::null,
};

use legion_trust::{
    MAX_FILE_SIZE, VerifiedPackage, Version, is_plugin_id, is_reparse_point, lock_path,
    require_newer, verify_sha256,
};
use tempfile::{Builder, NamedTempFile, TempDir};
use windows_sys::{
    Win32::{
        Storage::FileSystem::{
            DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
            FILE_TRAVERSE, FileDispositionInfo, SetFileInformationByHandle,
        },
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    },
    w,
};

use crate::{CATALOG_MANIFEST, CATALOG_SIGNATURE, Error, INSTALLER_NAME, Update};

const CACHE_COMPONENTS: &[&str] = &["plugins", "catalog_cache"];
const MAX_ETAG_BYTES: usize = 1024;

pub(crate) struct CatalogFiles {
    pub(crate) manifest: Vec<u8>,
    pub(crate) signature: Vec<u8>,
    pub(crate) etag: Vec<u8>,
}

pub(crate) fn read_catalog_files(root: &Path) -> io::Result<CatalogFiles> {
    let directory = root.join("plugins").join("catalog_cache");
    let _directory = lock_path(&directory, true)?;
    let lock = catalog_lock(&directory, false)?;
    lock.lock_shared()?;
    let slot = directory.join(catalog_slot(&directory)?);
    Ok(CatalogFiles {
        manifest: read_limited(&slot.join(CATALOG_MANIFEST), MAX_FILE_SIZE)?,
        signature: read_limited(&slot.join(CATALOG_SIGNATURE), 64)?,
        etag: read_limited(&slot.join("catalog.etag"), MAX_ETAG_BYTES).unwrap_or_default(),
    })
}

pub(crate) fn write_catalog_files(
    root: &Path,
    manifest: &[u8],
    signature: &[u8],
    etag: &[u8],
) -> io::Result<()> {
    let (directory, _directory) = create_directories(root, CACHE_COMPONENTS)?;
    let lock = catalog_lock(&directory, true)?;
    lock.lock()?;
    // The pointer is committed last. A partial write leaves the active snapshot intact.
    let next = match catalog_slot(&directory) {
        Ok("a") => "b",
        Ok(_) => "a",
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            ) =>
        {
            "a"
        }
        Err(error) => return Err(error),
    };
    let (slot, _slot) = create_directories(&directory, &[next])?;
    replace_file(&slot, CATALOG_MANIFEST, manifest)?;
    replace_file(&slot, CATALOG_SIGNATURE, signature)?;
    replace_file(&slot, "catalog.etag", etag)?;
    replace_file(&directory, "current", next.as_bytes())
}

fn catalog_lock(directory: &Path, write: bool) -> io::Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(write)
        .create(write)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(directory.join("lock"))?;
    let metadata = lock.metadata()?;
    if !metadata.is_file() || is_reparse_point(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid catalog cache lock",
        ));
    }
    Ok(lock)
}

fn catalog_slot(directory: &Path) -> io::Result<&'static str> {
    match read_limited(&directory.join("current"), 1)?.as_slice() {
        b"a" => Ok("a"),
        b"b" => Ok("b"),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid catalog cache pointer",
        )),
    }
}

fn read_limited(path: &Path, max: usize) -> io::Result<Vec<u8>> {
    let handles = lock_path(path, false)?;
    let file = handles.last().expect("lock_path opened the cache file");
    let mut data = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut data)?;
    if data.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "catalog cache file exceeds its limit",
        ));
    }
    Ok(data)
}

fn replace_file(directory: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut temporary = NamedTempFile::new_in(directory)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(directory.join(name))
        .map_err(|error| error.error)?;
    Ok(())
}

pub struct PreparedInstaller {
    update: Update,
    directory: TempDir,
}

pub fn stage_installer(
    root: &Path,
    update: Update,
    bytes: &[u8],
) -> Result<PreparedInstaller, Error> {
    verify_sha256(
        bytes,
        update.manifest.installer.size as u64,
        &update.manifest.installer.sha256,
    )?;
    let (parent, _parents) = create_directories(root, &["updates"])?;
    let directory = Builder::new().prefix("setup-").tempdir_in(parent)?;
    let path = directory.path().join(INSTALLER_NAME);
    let mut output = File::create_new(path)?;
    output.write_all(bytes)?;
    output.sync_all()?;
    Ok(PreparedInstaller { update, directory })
}

impl PreparedInstaller {
    pub fn version(&self) -> &str {
        self.update.version()
    }

    pub fn launch(mut self, current: &str) -> Result<(), Error> {
        self.try_launch(current)
    }

    pub fn try_launch(&mut self, current: &str) -> Result<(), Error> {
        require_newer(self.version(), current)?;
        let path = self.directory.path().join(INSTALLER_NAME);
        let handles = lock_path(&path, false)?;
        let file = handles
            .last()
            .ok_or(Error::Metadata("installer has no open handle"))?;
        verify_sha256(
            file,
            self.update.manifest.installer.size as u64,
            &self.update.manifest.installer.sha256,
        )?;
        let executable = path
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        let working_dir =
            std::env::var_os("SystemRoot").ok_or(Error::Metadata("missing Windows directory"))?;
        let working_dir = working_dir.encode_wide().chain([0]).collect::<Vec<_>>();
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                w!("runas"),
                executable.as_ptr(),
                null(),
                working_dir.as_ptr(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize <= 32 {
            return Err(io::Error::other(format!(
                "Windows did not start Setup ({})",
                result as isize
            ))
            .into());
        }
        drop(handles);
        // Setup may still be reading its executable after ShellExecuteW returns.
        self.directory.disable_cleanup(true);
        Ok(())
    }
}

pub fn install_plugin(root: &Path, package: &VerifiedPackage) -> Result<(), Error> {
    let manifest = package.manifest();
    let (parent, _parents) = create_directories(root, &["plugins", "installed", &manifest.id])?;
    let staging = Builder::new().prefix("install-").tempdir_in(&parent)?;
    let extracted = staging.path().join("payload");
    package.extract_to_new_directory(&extracted)?;
    let destination = parent.join(&manifest.version);
    match fs::rename(extracted, &destination) {
        Ok(()) => Ok(()),
        // A previous attempt may have committed the files before completing IPC.
        // The Agent independently verifies all files before registering this version.
        Err(_) if lock_path(&destination, true).is_ok() => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Removes versions older than the active version. Callers must serialize
/// pruning with changes to the plugin's active and rollback versions.
pub fn prune_old_plugin_versions(
    root: &Path,
    id: &str,
    active_version: &str,
    keep_previous: Option<&str>,
) -> Result<usize, Error> {
    if !is_plugin_id(id) {
        return Err(Error::Metadata("invalid plugin ID for version cleanup"));
    }
    let active = Version::parse(active_version).map_err(legion_trust::TrustError::from)?;
    let parent = root.join("plugins").join("installed").join(id);
    let _parents = match lock_prune_parents(&parent) {
        Ok(handles) => handles,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    let mut removed = 0;
    for entry in fs::read_dir(&parent)?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with("install-")
            || name.eq_ignore_ascii_case(active_version)
            || keep_previous.is_some_and(|version| name.eq_ignore_ascii_case(version))
        {
            continue;
        }
        if Version::parse(name).is_ok_and(|version| version.cmp_precedence(&active).is_lt())
            && prune_version_directory(&entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    Ok(removed)
}

fn lock_prune_parents(path: &Path) -> io::Result<Vec<File>> {
    // Validate path components and local drive type with the shared path checks.
    let _checked = lock_path(path, true)?;
    let parents: Vec<_> = path.ancestors().filter(|path| path.has_root()).collect();
    // Windows can ignore share modes on attribute-only handles. Open with traverse
    // access from the drive root down so no checked component can be replaced.
    parents
        .into_iter()
        .rev()
        .map(|parent| open_prune_directory(parent, FILE_TRAVERSE))
        .collect()
}

fn open_prune_directory(path: &Path, access: u32) -> io::Result<File> {
    let directory = OpenOptions::new()
        .access_mode(access | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let metadata = directory.metadata()?;
    if !metadata.is_dir() || is_reparse_point(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsafe plugin version directory",
        ));
    }
    Ok(directory)
}

fn prune_version_directory(path: &Path) -> io::Result<()> {
    // Keep the exact directory open without sharing DELETE while removing its contents.
    let directory = open_prune_directory(path, DELETE)?;
    for child in fs::read_dir(path)? {
        let child = child?;
        if child.file_type()?.is_dir() {
            // Rust removes junctions and symlinks without traversing their targets.
            fs::remove_dir_all(child.path())?;
        } else {
            fs::remove_file(child.path())?;
        }
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // The handle identifies the checked directory even if its path is reused later.
    let status = unsafe {
        SetFileInformationByHandle(
            directory.as_raw_handle(),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if status == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn create_directories(root: &Path, components: &[&str]) -> io::Result<(PathBuf, Vec<File>)> {
    let parent = root
        .parent()
        .ok_or_else(|| io::Error::other("missing data directory parent"))?;
    let mut locks = lock_path(parent, true)?;
    let mut path = root.to_owned();
    for (index, name) in std::iter::once("")
        .chain(components.iter().copied())
        .enumerate()
    {
        if index != 0 {
            path.push(name);
        }
        match fs::create_dir(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        locks = lock_path(&path, true)?;
    }
    Ok((path, locks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_catalog_replacement_leaves_the_previous_pair_and_etag_readable() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write_catalog_files(root, b"one", b"sig one", b"tag one").unwrap();
        let blocked = root.join("plugins/catalog_cache/b").join(CATALOG_SIGNATURE);
        fs::create_dir_all(&blocked).unwrap();
        assert!(write_catalog_files(root, b"two", b"sig two", b"tag two").is_err());
        let files = read_catalog_files(root).unwrap();
        assert_eq!(files.manifest, b"one");
        assert_eq!(files.signature, b"sig one");
        assert_eq!(files.etag, b"tag one");
        fs::remove_dir(blocked).unwrap();
        write_catalog_files(root, b"two", b"sig two", b"tag two").unwrap();
        let files = read_catalog_files(root).unwrap();
        assert_eq!(files.manifest, b"two");
        assert_eq!(files.signature, b"sig two");
        assert_eq!(files.etag, b"tag two");
    }

    #[test]
    fn prunes_only_old_unprotected_version_directories() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let plugins = root.join("plugins/installed");
        let plugin = plugins.join("example");
        for name in [
            "1.0.0",
            "1.1.0",
            "1.2.0",
            "1.3.0",
            "1.4.0",
            "install-123",
            "misc",
        ] {
            let payload = plugin.join(name).join("nested");
            fs::create_dir_all(&payload).unwrap();
            fs::write(payload.join("script.lua"), b"return {}").unwrap();
        }
        fs::write(plugin.join("0.9.0"), b"regular file").unwrap();
        let other = plugins.join("another/1.0.0");
        fs::create_dir_all(&other).unwrap();
        assert_eq!(
            prune_old_plugin_versions(root, "example", "1.3.0", Some("1.2.0")).unwrap(),
            2
        );
        for name in ["0.9.0", "1.2.0", "1.3.0", "1.4.0", "install-123", "misc"] {
            assert!(plugin.join(name).exists(), "{name}");
        }
        assert!(!plugin.join("1.0.0").exists());
        assert!(!plugin.join("1.1.0").exists());
        assert!(other.is_dir());
        assert_eq!(
            prune_old_plugin_versions(root, "missing", "1.3.0", None).unwrap(),
            0
        );
        assert!(prune_old_plugin_versions(root, "../another", "1.3.0", None).is_err());
        assert!(prune_old_plugin_versions(root, "another", "1.3", None).is_err());
        assert!(other.is_dir());
    }

    #[test]
    fn continues_pruning_after_an_occupied_version() {
        let temp = tempfile::tempdir().unwrap();
        let plugin = temp.path().join("plugins/installed/example");
        let busy = plugin.join("1.0.0");
        let old = plugin.join("1.1.0");
        fs::create_dir_all(&busy).unwrap();
        fs::create_dir_all(&old).unwrap();
        let _busy = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&busy)
            .unwrap();
        assert_eq!(
            prune_old_plugin_versions(temp.path(), "example", "1.2.0", None).unwrap(),
            1
        );
        assert!(busy.is_dir());
        assert!(!old.exists());
    }

    #[test]
    fn preserves_version_links_and_refuses_linked_plugin_roots() {
        use std::os::windows::fs::symlink_dir;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let installed = root.join("plugins/installed");
        let plugin = installed.join("example");
        let external = root.join("external");
        fs::create_dir_all(&plugin).unwrap();
        fs::create_dir_all(external.join("1.0.0")).unwrap();
        let linked_version = plugin.join("1.0.0");
        match symlink_dir(&external, &linked_version) {
            Ok(()) => {}
            Err(error) if error.raw_os_error() == Some(1314) => return,
            Err(error) => panic!("could not create test symlink: {error}"),
        }
        symlink_dir(&external, installed.join("linked")).unwrap();
        assert_eq!(
            prune_old_plugin_versions(root, "example", "1.1.0", None).unwrap(),
            0
        );
        assert!(prune_old_plugin_versions(root, "linked", "1.1.0", None).is_err());
        assert!(is_reparse_point(
            &fs::symlink_metadata(linked_version).unwrap()
        ));
        assert!(external.join("1.0.0").is_dir());
    }
}
