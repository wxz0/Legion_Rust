use std::{
    fs::{self, File},
    io::{self, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null,
};

use legion_trust::{VerifiedPackage, lock_path, require_newer, verify_sha256};
use tempfile::{Builder, TempDir};
use windows_sys::{
    Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    w,
};

use crate::{Error, INSTALLER_NAME, Update};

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
