use std::{
    fs::{self, OpenOptions},
    io,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr::null_mut,
    time::Duration,
};

use legion_app::Client;
use legion_hal::backends::{
    app_data, autostart,
    interactive_user::{as_user, launch_desktop, require_same_account_elevation, wide},
    lenovo_startup,
    processes::{self, MatchIndex},
    protected_data,
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, LocalFree},
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
                SE_FILE_OBJECT, SetSecurityInfo,
            },
            DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
            OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{
            CreateDirectoryW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_SHARE_READ, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
        },
        System::Registry::{
            HKEY, KEY_WRITE, RegCloseKey, RegDeleteKeyValueW, RegDeleteTreeW, RegOpenCurrentUser,
        },
    },
    w,
};

pub async fn run(args: &[String]) -> Result<i32, Box<dyn std::error::Error>> {
    require_same_account_elevation()?;
    let existing = app_data::existing_install_dir()?;
    match args {
        [command] if command == "check" => {
            if let Some(path) = &existing {
                autostart::require_protected_install_path(path, true)?;
            }
            return Ok(0);
        }
        [command, directory] if matches!(command.as_str(), "check-path" | "prepare-path") => {
            let (path, present) = check_install_path(directory, existing.as_deref())?;
            if command == "prepare-path" {
                if !present {
                    create_install_directory(&path)?;
                    return Ok(13);
                }
                autostart::require_protected_install_contents(&path)?;
            }
            return Ok(0);
        }
        _ => {}
    }
    // Setup pauses the old task before publishing the selected path. All post-install
    // and uninstall operations require the registered, protected product directory.
    let before_install = matches!(
        args.first().map(String::as_str),
        Some("pause-task" | "resume-task" | "stop-agent" | "prepare-storage")
    );
    match &existing {
        Some(path) => {
            autostart::require_protected_install_path(path, before_install)?;
        }
        None if !before_install => return Err("no registered Legion Rust installation".into()),
        None => {}
    }
    let agent = app_data::install_agent()?;
    match args {
        [command] if command == "check-uninstall" => {
            if lenovo_startup::has_pending_recovery()? {
                return Ok(12);
            }
        }
        [command] if command == "restore-lenovo-startup" => lenovo_startup::manage(false)?,
        [command] if command == "pause-task" => {
            return Ok(match autostart::pause_installed_task()? {
                None => 0,
                Some(false) => 10,
                Some(true) => 11,
            });
        }
        [command] if command == "resume-task" => autostart::resume_installed_task()?,
        [command] if command == "remove-task" => autostart::remove_installed_task()?,
        [command] if command == "stop-agent" => stop_agent(&agent).await?,
        [command] if command == "prepare-storage" => prepare_storage(&app_data::machine_data()?)?,
        [command, mode] if command == "configure-task" && matches!(mode.as_str(), "on" | "off") => {
            let logon = mode == "on";
            if autostart::set(&agent, logon)? != logon {
                return Err("installed task did not retain the selected logon preference".into());
            }
        }
        [command] if command == "launch" => {
            if autostart::demand_start(true)? != autostart::DemandStart::Requested {
                return Err("installed Agent task is missing".into());
            }
            launch_desktop(&agent.with_file_name("LegionUI.exe"))?;
        }
        [command, mode]
            if command == "clean-user" && matches!(mode.as_str(), "keep" | "delete") =>
        {
            as_user(|| clean_user(mode == "delete"))??;
            protected_data::remove_approvals()?;
        }
        _ => return Err("unknown setup operation".into()),
    }
    Ok(0)
}

fn check_install_path(
    directory: &str,
    existing: Option<&Path>,
) -> Result<(PathBuf, bool), Box<dyn std::error::Error>> {
    let path = app_data::parse_install_dir(directory)?;
    if existing.is_some_and(|registered| !app_data::same_install_dir(&path, registered)) {
        return Err("upgrades must use the existing installation directory".into());
    }
    let present = autostart::require_protected_install_path(&path, true)?;
    if present && existing.is_none() && fs::read_dir(&path)?.next().transpose()?.is_some() {
        return Err("a new installation requires an empty product directory".into());
    }
    Ok((path, present))
}

fn create_install_directory(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    // SYSTEM and Administrators may modify Setup's files. Ordinary users can launch them.
    let descriptor = SecurityDescriptor::new(w!(
        "O:BAG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)"
    ))?;
    descriptor.create_directory(path)?;
    if let Err(error) = autostart::require_protected_install_path(path, false) {
        let _ = fs::remove_dir(path);
        return Err(error.into());
    }
    Ok(())
}

fn installed_agent_pid(path: &Path) -> io::Result<Option<u32>> {
    let matches = MatchIndex {
        executables: ["legionagent.exe".into()].into(),
        ..MatchIndex::default()
    };
    Ok(processes::enumerate_matching(&matches)?
        .into_iter()
        .find(|process| {
            process
                .full_path
                .as_deref()
                .is_some_and(|image| image.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
        })
        .map(|process| process.pid))
}

async fn stop_agent(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let Some(pid) = installed_agent_pid(path)? else {
        return Ok(());
    };
    Client::new(false)?.shutdown_process(pid).await?;
    tokio::time::timeout(Duration::from_secs(8), async {
        while installed_agent_pid(path)?.is_some() {
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        Ok::<_, io::Error>(())
    })
    .await??;
    Ok(())
}

fn clean_user(delete: bool) -> io::Result<()> {
    let mut user: HKEY = null_mut();
    let result = unsafe { RegOpenCurrentUser(KEY_WRITE, &mut user) };
    if result != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    let run = unsafe {
        RegDeleteKeyValueW(
            user,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            w!("LegionRust"),
        )
    };
    let settings = if delete && (run == ERROR_SUCCESS || run == ERROR_FILE_NOT_FOUND) {
        unsafe { RegDeleteTreeW(user, w!("Software\\LegionRust")) }
    } else {
        ERROR_SUCCESS
    };
    unsafe { RegCloseKey(user) };
    for result in [run, settings] {
        if result != ERROR_SUCCESS && result != ERROR_FILE_NOT_FOUND {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
    }
    clean_user_files(&app_data::product_data()?, delete)
}

fn clean_user_files(root: &Path, delete: bool) -> io::Result<()> {
    if delete {
        remove_plain_directory(root)?;
    } else {
        remove_plain_directory(&root.join("updates"))?;
        remove_plain_directory(&root.join("plugins").join("tmp"))?;
    }
    Ok(())
}

fn remove_plain_directory(path: &Path) -> io::Result<()> {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
        return Err(io::Error::other(
            "refusing to remove a redirected user data directory",
        ));
    }
    for ancestor in path.ancestors().skip(1).filter(|path| path.has_root()) {
        if ancestor.symlink_metadata()?.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other(
                "refusing to remove data below a reparse point",
            ));
        }
    }
    fs::remove_dir_all(path)
}

struct SecurityDescriptor(*mut core::ffi::c_void);

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

impl SecurityDescriptor {
    fn new(sddl: *const u16) -> io::Result<Self> {
        let mut descriptor = null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl,
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor))
    }

    fn create_directory(&self, path: &Path) -> io::Result<()> {
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        };
        if unsafe { CreateDirectoryW(wide(path.as_os_str()).as_ptr(), &attributes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn prepare_storage(path: &Path) -> io::Result<()> {
    for ancestor in path.ancestors().skip(1).filter(|path| path.has_root()) {
        if ancestor.symlink_metadata()?.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("redirected ProgramData directory"));
        }
    }
    let descriptor = SecurityDescriptor::new(w!("O:BAG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"))?;
    let error = match descriptor.create_directory(path) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    if error.kind() != io::ErrorKind::AlreadyExists {
        return Err(error);
    }
    let handle = OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC | WRITE_OWNER)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = handle.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
        return Err(io::Error::other("invalid protected data directory"));
    }
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut present = 0;
    let mut defaulted = 0;
    unsafe {
        if GetSecurityDescriptorOwner(descriptor.0, &mut owner, &mut defaulted) == 0
            || GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut acl, &mut defaulted) == 0
            || present == 0
        {
            return Err(io::Error::last_os_error());
        }
        let result = SetSecurityInfo(
            handle.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            owner,
            null_mut(),
            acl,
            null_mut(),
        );
        if result != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_cannot_move_the_registered_installation() {
        let installed = Path::new(r"D:\Legion Rust");
        let error = check_install_path(r"E:\Legion Rust", Some(installed)).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("existing installation directory")
        );
    }

    #[test]
    #[ignore = "read-only preflight against the local Windows volume ACLs"]
    fn native_install_directory_preflight() -> Result<(), Box<dyn std::error::Error>> {
        let default = app_data::default_install_dir()?;
        let probe_name = format!("LegionRust-Verification-{}", std::process::id());
        let mut paths = vec![default.with_file_name(&probe_name)];
        if let Some(root) = std::env::var_os("LEGION_INSTALL_TEST_DRIVE") {
            paths.push(PathBuf::from(root).join(&probe_name));
        }
        for selected in paths {
            // Exercise first-install/reinstall and same-path upgrade selection without creating directories.
            assert!(!selected.exists(), "probe directory already exists");
            let name = selected.to_str().unwrap();
            assert_eq!(check_install_path(name, None)?, (selected.clone(), false));
            assert_eq!(
                check_install_path(name, Some(&selected))?,
                (selected.clone(), false)
            );
            assert!(!selected.exists());
        }
        let registered = app_data::existing_install_dir()?.unwrap_or(default);
        assert_eq!(
            app_data::install_agent()?,
            registered.join("LegionAgent.exe")
        );
        Ok(())
    }

    #[test]
    fn personal_configuration_can_survive_uninstall_or_be_deleted() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!(
            "legion-install-config-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir(&root)?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let personal = [
            "automation.toml",
            "game_scheduler.toml",
            "plugins/settings/demo.toml",
            "plugins/installed/demo/manifest.json",
        ];
        let temporary = ["updates/staged.exe", "plugins/tmp/download"];
        for name in personal.into_iter().chain(temporary) {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, name)?;
        }

        // A populated, ordinary-user-writable directory cannot host the elevated Agent.
        assert!(check_install_path(root.to_str().unwrap(), None).is_err());

        clean_user_files(&root, false)?;
        clean_user_files(&root, false)?;
        for name in personal {
            assert_eq!(fs::read_to_string(root.join(name))?, name);
        }
        for name in temporary {
            assert!(!root.join(name).exists());
        }

        clean_user_files(&root, true)?;
        clean_user_files(&root, true)?;
        assert!(!root.exists());
        Ok(())
    }
}
