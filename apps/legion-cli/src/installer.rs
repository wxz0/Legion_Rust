use std::{
    fs::{self, OpenOptions},
    io,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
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
    autostart::require_protected_install_dir()?;
    let agent = app_data::install_agent()?;
    match args {
        [command] if command == "check" => {}
        [command] if command == "check-uninstall" => {
            if lenovo_startup::status()?
                .iter()
                .any(|item| item.paused_by_us)
            {
                return Err("restore Lenovo startup items before uninstalling".into());
            }
        }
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
    let root = app_data::product_data()?;
    if delete {
        remove_plain_directory(&root)?;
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

fn prepare_storage(path: &Path) -> io::Result<()> {
    for ancestor in path.ancestors().skip(1).filter(|path| path.has_root()) {
        if ancestor.symlink_metadata()?.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("redirected ProgramData directory"));
        }
    }
    let mut descriptor = null_mut();
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("O:BAG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    struct Descriptor(*mut core::ffi::c_void);
    impl Drop for Descriptor {
        fn drop(&mut self) {
            unsafe { LocalFree(self.0) };
        }
    }
    let descriptor = Descriptor(descriptor);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    if unsafe { CreateDirectoryW(wide(path.as_os_str()).as_ptr(), &attributes) } != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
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
