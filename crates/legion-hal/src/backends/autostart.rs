use legion_common::{AgentAutostartBlocker, HalError};
use std::{ffi::OsStr, os::windows::ffi::OsStrExt, path::Path};
use windows::{
    Win32::{
        Foundation::{VARIANT_FALSE, VARIANT_TRUE},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            TaskScheduler::*,
            Variant::VARIANT,
        },
    },
    core::{BSTR, Interface},
};

const FOLDER: &str = r"\LegionRust";
const TASK: &str = "LegionAgent";

pub fn status(exe: &Path) -> Result<bool, HalError> {
    operation(exe, None)
}
pub fn set(exe: &Path, enabled: bool) -> Result<bool, HalError> {
    operation(exe, Some(enabled))
}

pub fn pause_installed_task() -> Result<Option<bool>, HalError> {
    maintain_task(|_, task| {
        let enabled = logon_enabled(task)?;
        unsafe { task.SetEnabled(VARIANT_FALSE).map_err(map)? };
        Ok(enabled)
    })
}

pub fn resume_installed_task() -> Result<(), HalError> {
    maintain_task(|_, task| unsafe { task.SetEnabled(VARIANT_TRUE).map_err(map) }).map(|_| ())
}

pub fn remove_installed_task() -> Result<(), HalError> {
    maintain_task(|folder, _| unsafe { folder.DeleteTask(&BSTR::from(TASK), 0).map_err(map) })
        .map(|_| ())
}

fn maintain_task<T>(
    action: impl FnOnce(&ITaskFolder, &IRegisteredTask) -> Result<T, HalError>,
) -> Result<Option<T>, HalError> {
    let installed =
        super::app_data::install_agent().map_err(|error| HalError::Backend(error.to_string()))?;
    let sid = user_sid()?;
    let (_apartment, service) = connect()?;
    let Some(folder) = optional(unsafe { service.GetFolder(&BSTR::from(FOLDER)) })? else {
        return Ok(None);
    };
    let Some(task) = optional(unsafe { folder.GetTask(&BSTR::from(TASK)) })? else {
        return Ok(None);
    };
    ensure_owned(&task, &marker(&sid))?;
    if !matches_path(&task, &installed)? {
        return Err(HalError::Conflict);
    }
    action(&folder, &task).map(Some)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemandStart {
    Missing,
    Ready,
    Requested,
}

/// Query or run the installed task using the caller's session and token.
pub fn demand_start(run: bool) -> Result<DemandStart, HalError> {
    let exe =
        super::app_data::install_agent().map_err(|error| HalError::Backend(error.to_string()))?;
    let sid = user_sid()?;
    let (_apartment, service) = connect()?;
    let Some(folder) = optional(unsafe { service.GetFolder(&BSTR::from(FOLDER)) })? else {
        return Ok(DemandStart::Missing);
    };
    let Some(task) = optional(unsafe { folder.GetTask(&BSTR::from(TASK)) })? else {
        return Ok(DemandStart::Missing);
    };
    ensure_owned(&task, &marker(&sid))?;
    if !matches_path(&task, &exe)? {
        return Err(HalError::Conflict);
    }
    check_enable(&exe).map_err(|(_, error)| error)?;
    unsafe {
        let settings = task.Definition().map_err(map)?.Settings().map_err(map)?;
        let mut on_demand = VARIANT_FALSE;
        settings.AllowDemandStart(&mut on_demand).map_err(map)?;
        if task.Enabled().map_err(map)? == VARIANT_FALSE || on_demand == VARIANT_FALSE {
            return Err(HalError::Unsupported);
        }
        if run {
            task.Run(&VARIANT::default()).map_err(map)?;
        }
    }
    Ok(if run {
        DemandStart::Requested
    } else {
        DemandStart::Ready
    })
}

fn user_sid() -> Result<String, HalError> {
    super::interactive_user::sid().map_err(|error| HalError::Backend(error.to_string()))
}

fn marker(sid: &str) -> BSTR {
    BSTR::from(format!("LegionRust Agent self-registration v1 ({sid})"))
}

fn connect() -> Result<(Apartment, ITaskService), HalError> {
    let empty = VARIANT::default();
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(map)?;
        let apartment = Apartment;
        let service: ITaskService =
            CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).map_err(map)?;
        service
            .Connect(&empty, &empty, &empty, &empty)
            .map_err(map)?;
        Ok((apartment, service))
    }
}

/// Read-only preflight for Settings. Enabling repeats the same checks at write time.
pub fn enable_blocker(exe: &Path) -> Option<AgentAutostartBlocker> {
    check_enable(exe).err().map(|(blocker, _)| blocker)
}

/// Validate the selected product directory before Setup creates or writes files.
/// Its parent must already exist; a missing leaf is created with a protected ACL.
pub fn require_protected_install_path(path: &Path, allow_missing: bool) -> Result<bool, HalError> {
    super::app_data::require_fixed_install_volume(path)
        .map_err(|error| HalError::Backend(error.to_string()))?;
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => {
            ensure_protected(path, path)?;
            require_long_install_path(path)?;
            Ok(true)
        }
        Ok(_) => Err(HalError::Conflict),
        Err(error) if allow_missing && error.kind() == std::io::ErrorKind::NotFound => {
            let parent = path.parent().ok_or(HalError::Unsupported)?;
            ensure_protected(parent, path)?;
            if !parent.is_dir() {
                return Err(HalError::Unsupported);
            }
            require_long_install_path(parent)?;
            Ok(false)
        }
        Err(error) => Err(HalError::Backend(error.to_string())),
    }
}

fn require_long_install_path(path: &Path) -> Result<(), HalError> {
    let canonical = path
        .canonicalize()
        .map_err(|error| HalError::Backend(error.to_string()))?;
    let matches = canonical
        .to_str()
        .and_then(|value| value.strip_prefix(r"\\?\"))
        .is_some_and(|value| super::app_data::same_install_dir(Path::new(value), path));
    if !matches {
        return Err(HalError::Backend(
            "installation path must use the physical long directory name".into(),
        ));
    }
    Ok(())
}

/// An upgrade must not write through a redirected or ordinary-user-writable file
/// left inside the previously installed product directory.
pub fn require_protected_install_contents(directory: &Path) -> Result<(), HalError> {
    use std::os::windows::fs::MetadataExt;
    let map_io = |error: std::io::Error| HalError::Backend(error.to_string());
    for entry in directory.read_dir().map_err(map_io)? {
        let entry = entry.map_err(map_io)?;
        let info = entry.path().symlink_metadata().map_err(map_io)?;
        if info.file_attributes() & 0x400 != 0 {
            return Err(HalError::Conflict);
        }
        let path = entry.path();
        ensure_protected(&path, if info.is_dir() { &path } else { directory })?;
        if info.is_dir() {
            require_protected_install_contents(&path)?;
        }
    }
    Ok(())
}

fn check_enable(exe: &Path) -> Result<(), (AgentAutostartBlocker, HalError)> {
    let installed = super::app_data::install_agent().map_err(|error| {
        (
            AgentAutostartBlocker::InstallPathUnavailable,
            HalError::Backend(error.to_string()),
        )
    })?;
    if !installed.as_os_str().eq_ignore_ascii_case(exe.as_os_str()) {
        return Err((
            AgentAutostartBlocker::NotInstalled,
            HalError::Backend(format!(
                "administrator startup requires the protected installed agent: {}",
                installed.display()
            )),
        ));
    }
    let product = exe.parent().ok_or((
        AgentAutostartBlocker::InstallPathUnavailable,
        HalError::Unsupported,
    ))?;
    super::app_data::require_fixed_install_volume(product).map_err(|error| {
        (
            AgentAutostartBlocker::UnsafeInstall,
            HalError::Backend(error.to_string()),
        )
    })?;
    ensure_protected(exe, product).map_err(|error| (AgentAutostartBlocker::UnsafeInstall, error))
}

fn operation(exe: &Path, enabled: Option<bool>) -> Result<bool, HalError> {
    if !exe.is_absolute()
        || !exe.is_file()
        || !exe
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("LegionAgent.exe"))
    {
        return Err(HalError::Unsupported);
    }
    if enabled.is_some() {
        check_enable(exe).map_err(|(_, error)| error)?;
    }
    let sid = user_sid()?;
    let marker = marker(&sid);
    let user = BSTR::from(sid.as_str());
    let empty = VARIANT::default();
    // The ordinary interactive user can inspect and run the task, with no modification rights.
    let acl = BSTR::from(format!(
        "O:BAG:SYD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGX;;;{sid})"
    ));
    let (_apartment, service) = connect()?;
    let folder = match optional(unsafe { service.GetFolder(&BSTR::from(FOLDER)) })? {
        Some(folder) => folder,
        None if enabled.is_some() => {
            let root = unsafe { service.GetFolder(&BSTR::from(r"\")).map_err(map)? };
            unsafe {
                root.CreateFolder(&BSTR::from("LegionRust"), &VARIANT::from(acl.clone()))
                    .map_err(map)?
            }
        }
        None => return Ok(false),
    };
    let task_name = BSTR::from(TASK);
    let prior = optional(unsafe { folder.GetTask(&task_name) })?;
    if let Some(task) = &prior {
        ensure_owned(task, &marker)?;
    }
    match enabled {
        Some(enabled) => {
            let definition = unsafe { service.NewTask(0).map_err(map)? };
            let path = wide_bstr(exe.as_os_str());
            let parent = wide_bstr(exe.parent().ok_or(HalError::Unsupported)?.as_os_str());
            unsafe {
                folder.SetSecurityDescriptor(&acl, 0).map_err(map)?;
                let registration = definition.RegistrationInfo().map_err(map)?;
                registration.SetAuthor(&marker).map_err(map)?;
                registration
                    .SetDescription(&BSTR::from(
                        "Start the Legion Rust Agent for this interactive user",
                    ))
                    .map_err(map)?;
                let principal = definition.Principal().map_err(map)?;
                principal.SetUserId(&user).map_err(map)?;
                principal
                    .SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)
                    .map_err(map)?;
                principal.SetRunLevel(TASK_RUNLEVEL_HIGHEST).map_err(map)?;
                let trigger: ILogonTrigger = definition
                    .Triggers()
                    .map_err(map)?
                    .Create(TASK_TRIGGER_LOGON)
                    .map_err(map)?
                    .cast()
                    .map_err(map)?;
                trigger.SetUserId(&user).map_err(map)?;
                trigger
                    .SetEnabled(if enabled { VARIANT_TRUE } else { VARIANT_FALSE })
                    .map_err(map)?;
                // Give the interactive desktop time to become available for ordinary-user I/O.
                trigger.SetDelay(&BSTR::from("PT15S")).map_err(map)?;
                let settings = definition.Settings().map_err(map)?;
                settings.SetEnabled(VARIANT_TRUE).map_err(map)?;
                settings.SetAllowDemandStart(VARIANT_TRUE).map_err(map)?;
                settings
                    .SetDisallowStartIfOnBatteries(VARIANT_FALSE)
                    .map_err(map)?;
                settings
                    .SetStopIfGoingOnBatteries(VARIANT_FALSE)
                    .map_err(map)?;
                settings.SetStartWhenAvailable(VARIANT_TRUE).map_err(map)?;
                settings
                    .SetExecutionTimeLimit(&BSTR::from("PT0S"))
                    .map_err(map)?;
                settings
                    .SetMultipleInstances(TASK_INSTANCES_IGNORE_NEW)
                    .map_err(map)?;
                let action: IExecAction = definition
                    .Actions()
                    .map_err(map)?
                    .Create(TASK_ACTION_EXEC)
                    .map_err(map)?
                    .cast()
                    .map_err(map)?;
                action.SetPath(&path).map_err(map)?;
                action
                    .SetArguments(&BSTR::from("--background"))
                    .map_err(map)?;
                action.SetWorkingDirectory(&parent).map_err(map)?;
                let flag = if prior.is_some() {
                    TASK_UPDATE
                } else {
                    TASK_CREATE
                };
                let task = folder
                    .RegisterTaskDefinition(
                        &task_name,
                        &definition,
                        flag.0
                            | TASK_IGNORE_REGISTRATION_TRIGGERS.0
                            | TASK_DONT_ADD_PRINCIPAL_ACE.0,
                        &VARIANT::from(user),
                        &empty,
                        TASK_LOGON_INTERACTIVE_TOKEN,
                        &VARIANT::from(acl),
                    )
                    .map_err(map)?;
                ensure_owned(&task, &marker)?;
                if matches_path(&task, exe)? && task.Enabled().map_err(map)? != VARIANT_FALSE {
                    logon_enabled(&task)
                } else {
                    Err(HalError::Backend(
                        "startup task readback did not match".into(),
                    ))
                }
            }
        }
        None => match prior {
            None => Ok(false),
            Some(task) => {
                let active = unsafe { task.Enabled().map_err(map)? } != VARIANT_FALSE;
                if active && !matches_path(&task, exe)? {
                    return Err(HalError::Backend(
                        "startup task points to another LegionAgent build".into(),
                    ));
                }
                if active {
                    logon_enabled(&task)
                } else {
                    Ok(false)
                }
            }
        },
    }
}

fn logon_enabled(task: &IRegisteredTask) -> Result<bool, HalError> {
    unsafe {
        let triggers = task.Definition().map_err(map)?.Triggers().map_err(map)?;
        let mut count = 0;
        triggers.Count(&mut count).map_err(map)?;
        for index in 1..=count {
            let trigger = triggers.get_Item(index).map_err(map)?;
            let mut kind = TASK_TRIGGER_TYPE2::default();
            trigger.Type(&mut kind).map_err(map)?;
            if kind == TASK_TRIGGER_LOGON {
                let mut enabled = VARIANT_FALSE;
                trigger.Enabled(&mut enabled).map_err(map)?;
                if enabled != VARIANT_FALSE {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn ensure_owned(task: &IRegisteredTask, marker: &BSTR) -> Result<(), HalError> {
    let mut author = BSTR::new();
    unsafe {
        task.Definition()
            .map_err(map)?
            .RegistrationInfo()
            .map_err(map)?
            .Author(&mut author)
            .map_err(map)?;
    }
    if author != *marker {
        Err(HalError::Conflict)
    } else {
        Ok(())
    }
}

fn matches_path(task: &IRegisteredTask, exe: &Path) -> Result<bool, HalError> {
    let mut count = 0;
    let mut path = BSTR::new();
    let mut args = BSTR::new();
    unsafe {
        let actions = task.Definition().map_err(map)?.Actions().map_err(map)?;
        actions.Count(&mut count).map_err(map)?;
        if count != 1 {
            return Ok(false);
        }
        let action: IExecAction = actions.get_Item(1).map_err(map)?.cast().map_err(map)?;
        action.Path(&mut path).map_err(map)?;
        action.Arguments(&mut args).map_err(map)?;
    }
    Ok(args == "--background"
        && OsStr::new(&path.to_string()).eq_ignore_ascii_case(exe.as_os_str()))
}

fn wide_bstr(text: &OsStr) -> BSTR {
    BSTR::from_wide(&text.encode_wide().collect::<Vec<_>>())
}

pub(super) fn optional<T>(result: windows::core::Result<T>) -> Result<Option<T>, HalError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if matches!(error.code().0 as u32, 0x8007_0002 | 0x8007_0003) => Ok(None),
        Err(error) => Err(map(error)),
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

pub(super) fn map(error: windows::core::Error) -> HalError {
    if error.code().0 as u32 == 0x8007_0005 {
        HalError::AccessDenied
    } else {
        HalError::Backend(error.to_string())
    }
}

// An elevated logon task must never execute a binary an ordinary desktop process can replace.
fn ensure_protected(target: &Path, protected_directory: &Path) -> Result<(), HalError> {
    use std::{
        fs::OpenOptions,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };
    use windows_sys::Win32::{
        Foundation::{GENERIC_ALL, GENERIC_WRITE},
        Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL,
        },
    };
    const MODIFY_CONTENT: [u32; 2] = [0x0002, 0x0004]; // For directories: FILE_ADD_FILE and FILE_ADD_SUBDIRECTORY.
    const REPLACE: [u32; 3] = [0x0001_0000, 0x0004_0000, 0x0008_0000]; // DELETE, WRITE_DAC, WRITE_OWNER
    const DELETE_CHILD: u32 = 0x0040;
    let checked = super::interactive_user::as_user(|| -> std::io::Result<()> {
        for path in target.ancestors() {
            let info = path.symlink_metadata()?;
            if info.file_attributes() & 0x400 != 0 {
                return Err(std::io::Error::other(format!(
                    "installation path contains a reparse point: {}",
                    path.display()
                )));
            }
            // Check the ACL for other ordinary accounts too. A writable ancestor
            // would let another account redirect the elevated task's action.
            let content = path == protected_directory || (path == target && info.is_file());
            // The root of a fixed volume cannot itself be renamed or deleted.
            // Its ACL must still deny changes of ownership and permissions.
            let mut unsafe_rights = GENERIC_ALL | REPLACE[1] | REPLACE[2];
            if path.parent().is_some() {
                unsafe_rights |= REPLACE[0];
            }
            if info.is_dir() {
                unsafe_rights |= DELETE_CHILD;
            }
            if content {
                unsafe_rights |= GENERIC_WRITE | MODIFY_CONTENT.into_iter().fold(0, |a, b| a | b);
            }
            let handle = OpenOptions::new()
                .access_mode(READ_CONTROL)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)?;
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Security::Authorization::SE_FILE_OBJECT;
            verify_protected_acl(
                handle.as_raw_handle(),
                SE_FILE_OBJECT,
                unsafe_rights,
                &path.display().to_string(),
            )?;
            // Creation rights matter inside the directory containing the product or executable.
            // At higher ancestors, only deleting a child or replacing the ancestor affects it.
            for right in MODIFY_CONTENT
                .into_iter()
                .filter(|_| (path == target && info.is_file()) || path == protected_directory)
                .chain([DELETE_CHILD].into_iter().filter(|_| info.is_dir()))
                .chain(REPLACE.into_iter().filter(|_| path.parent().is_some()))
            {
                match OpenOptions::new()
                    .access_mode(right)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(path)
                {
                    Ok(_) => {
                        return Err(std::io::Error::other(format!(
                            "the ordinary desktop user has access {right:#x} to {}",
                            path.display()
                        )));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {}
                    Err(error) => return Err(error), // An ambiguous check is not a safety proof.
                }
            }
        }
        Ok(())
    })
    .and_then(|result| result);
    checked.map_err(|error| {
        HalError::Backend(format!(
            "administrator startup requires a protected Legion Rust installation: {error}"
        ))
    })
}

pub(super) fn verify_protected_acl(
    handle: std::os::windows::io::RawHandle,
    object_type: windows_sys::Win32::Security::Authorization::SE_OBJECT_TYPE,
    unsafe_rights: u32,
    name: &str,
) -> std::io::Result<()> {
    use std::ptr::{addr_of, null_mut};
    use windows_sys::Win32::{
        Foundation::{ERROR_SUCCESS, LocalFree},
        Security::{
            ACCESS_ALLOWED_ACE, ACE_HEADER,
            Authorization::{ConvertSidToStringSidW, GetSecurityInfo},
            DACL_SECURITY_INFORMATION, GetAce, INHERIT_ONLY_ACE, IsWellKnownSid,
            OWNER_SECURITY_INFORMATION, PSID, WinBuiltinAdministratorsSid, WinLocalSystemSid,
        },
    };
    struct Local(*mut core::ffi::c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            unsafe { LocalFree(self.0) };
        }
    }
    fn trusted(sid: PSID) -> bool {
        if sid.is_null() {
            return false;
        }
        if unsafe {
            IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
                || IsWellKnownSid(sid, WinLocalSystemSid) != 0
        } {
            return true;
        }
        // Windows' TrustedInstaller service owns some protected system folders.
        let mut text = null_mut();
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return false;
        }
        let _memory = Local(text.cast());
        let length = (0..)
            .take_while(|index| unsafe { *text.add(*index) != 0 })
            .count();
        let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
        value == "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
    }
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut descriptor = null_mut();
    let invalid = || std::io::Error::other(format!("unprotected owner or ACL: {name}"));
    unsafe {
        let result = GetSecurityInfo(
            handle,
            object_type,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        );
        if result != ERROR_SUCCESS {
            return Err(std::io::Error::from_raw_os_error(result as i32));
        }
        let _descriptor = Local(descriptor);
        if !trusted(owner) || acl.is_null() {
            return Err(invalid());
        }
        for index in 0..(*acl).AceCount as u32 {
            let mut ace = null_mut();
            if GetAce(acl, index, &mut ace) == 0 {
                return Err(invalid());
            }
            let header = &*ace.cast::<ACE_HEADER>();
            if header.AceFlags & INHERIT_ONLY_ACE as u8 != 0 || header.AceType == 1 {
                continue;
            }
            // File-system allow ACEs have this layout. Reject unfamiliar ACE types.
            if header.AceType != 0 {
                return Err(invalid());
            }
            let allowed = &*ace.cast::<ACCESS_ALLOWED_ACE>();
            if allowed.Mask & unsafe_rights != 0
                && !trusted(addr_of!(allowed.SidStart).cast_mut().cast())
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn development_executable_fails_install_preflight() {
        let development = Path::new(r"E:\source\target\debug\LegionAgent.exe");
        assert_eq!(
            enable_blocker(development),
            Some(AgentAutostartBlocker::NotInstalled)
        );
    }
}
