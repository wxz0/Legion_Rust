use legion_common::{ConflictSuite, ConflictSuiteStatus, HalError};
use std::{
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_SERVICE_DOES_NOT_EXIST,
            ERROR_SERVICE_NOT_ACTIVE, WAIT_ABANDONED, WAIT_OBJECT_0,
        },
        System::{
            Services::*,
            Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
        },
    },
    w,
};

const FN: &str = "LenovoFnAndFunctionKeys";

fn services(suite: ConflictSuite) -> &'static [&'static str] {
    match suite {
        ConflictSuite::Vantage => &["LenovoVantageService", "ImControllerService"],
        ConflictSuite::LegionZone => &[
            "LegionZoneService",
            "LZService",
            "StreamingService",
            "LenovoLightingService",
        ],
        ConflictSuite::LegionSpace => &["DAService"],
        ConflictSuite::FnKeys => &[FN],
    }
}

fn images(suite: ConflictSuite) -> &'static [&'static str] {
    match suite {
        ConflictSuite::Vantage => &[
            "bghelper.exe",
            "lenovo.modern.imcontroller.exe",
            "lenovovantage.exe",
        ],
        ConflictSuite::LegionZone => &[
            "legionzone.exe",
            "lenovolighting.exe",
            "lzagent.exe",
            "lzmain.exe",
            "lzservice.exe",
            "lztray.exe",
        ],
        ConflictSuite::LegionSpace => &["legionspace.exe", "lsdaemon.exe"],
        ConflictSuite::FnKeys => &[
            "lenovosmartkey.exe",
            "lenovoutilityservice.exe",
            "lenovoutilityui.exe",
        ],
    }
}

fn matches_suite_image(name: &str, full_path: &str) -> bool {
    if name == "bghelper.exe" {
        return full_path.contains("lenovo") || full_path.contains("vantage");
    }
    true
}

pub fn blocking_services() -> impl Iterator<Item = &'static str> {
    ConflictSuite::ALL
        .into_iter()
        .filter(|&suite| suite != ConflictSuite::FnKeys)
        .flat_map(services)
        .copied()
}

pub fn status() -> Result<Vec<ConflictSuiteStatus>, HalError> {
    let scm = connect()?;
    let mut result = Vec::new();
    for suite in ConflictSuite::ALL {
        let mut running_services = Vec::new();
        let mut installed = false;
        for &name in services(suite) {
            if let Some(service) = open(&scm, name, SERVICE_QUERY_STATUS)? {
                installed = true;
                let state = query(&service)?;
                if state.dwCurrentState != SERVICE_STOPPED {
                    running_services.push(name.to_owned());
                }
            }
        }
        let basenames = images(suite)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        let running_processes = super::processes::running(&basenames)
            .map_err(backend)?
            .into_iter()
            .collect::<Vec<_>>();
        result.push(ConflictSuiteStatus {
            suite,
            display_name: suite.display_name().into(),
            active: !running_services.is_empty() || !running_processes.is_empty(),
            installed: installed || !running_processes.is_empty(),
            running_services,
            running_processes,
            paused_services: Vec::new(),
        });
    }
    Ok(result)
}

pub fn fn_configured_disabled() -> Result<bool, HalError> {
    let scm = connect()?;
    let Some(service) = open(&scm, FN, SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS)? else {
        return Ok(false);
    };
    if query(&service)?.dwCurrentState != SERVICE_STOPPED {
        return Ok(false);
    }
    Ok(service_start_config(&service)?.start_type == SERVICE_DISABLED)
}

pub(super) struct ServiceStartConfig {
    pub start_type: u32,
    pub service_type: u32,
    pub image: String,
}

pub(super) fn service_start_config(service: &Sc) -> Result<ServiceStartConfig, HalError> {
    let mut len = 0;
    unsafe {
        QueryServiceConfigW(service.0, null_mut(), 0, &mut len);
    }
    if last_code() != ERROR_INSUFFICIENT_BUFFER || len == 0 || len > 8192 {
        return Err(last_error());
    }
    let mut storage = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
    let config = storage.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
    if unsafe { QueryServiceConfigW(service.0, config, len, &mut len) } == 0 {
        return Err(last_error());
    }
    let config = unsafe { &*config };
    let base = storage.as_ptr() as usize;
    let image = config.lpBinaryPathName as usize;
    let offset = image.checked_sub(base).ok_or(HalError::Conflict)?;
    if offset < size_of::<QUERY_SERVICE_CONFIGW>()
        || offset >= storage.len() * size_of::<usize>()
        || !offset.is_multiple_of(size_of::<u16>())
    {
        return Err(HalError::Conflict);
    }
    let available = (storage.len() * size_of::<usize>() - offset) / size_of::<u16>();
    let image = unsafe { std::slice::from_raw_parts(config.lpBinaryPathName, available) };
    let end = image
        .iter()
        .position(|&code| code == 0)
        .ok_or(HalError::Conflict)?;
    Ok(ServiceStartConfig {
        start_type: config.dwStartType,
        service_type: config.dwServiceType,
        image: String::from_utf16(&image[..end]).map_err(|_| HalError::Conflict)?,
    })
}

pub fn manage(suite: ConflictSuite, stop: bool) -> Result<(), HalError> {
    // Fn hotkeys are always read-only; conflicting suites are stopped directly (no pause/resume).
    if suite == ConflictSuite::FnKeys || !stop {
        return Err(HalError::Unsupported);
    }
    let _guard = lock_journal()?;
    let scm = connect()?;
    let mut errors = Vec::new();
    for &name in services(suite) {
        if let Err(error) = stop_service(&scm, name) {
            errors.push(format!("{name}: {error}"));
        }
    }
    if let Err(error) = super::processes::terminate_by_names(images(suite), matches_suite_image) {
        errors.push(format!("processes: {error}"));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(HalError::Backend(errors.join("; ")))
    }
}

fn stop_service(scm: &Sc, name: &str) -> Result<(), HalError> {
    if !blocking_services().any(|allowed| allowed == name) {
        return Err(HalError::Unsupported);
    }
    let Some(service) = open(scm, name, SERVICE_QUERY_STATUS | SERVICE_STOP)? else {
        return Ok(());
    };
    stop_open_service(&service)
}

pub(super) fn stop_open_service(service: &Sc) -> Result<(), HalError> {
    let state = query(service)?;
    if state.dwCurrentState == SERVICE_STOPPED {
        return Ok(());
    }
    if state.dwCurrentState != SERVICE_STOP_PENDING {
        if state.dwControlsAccepted & SERVICE_ACCEPT_STOP == 0 {
            return Err(HalError::Conflict);
        }
        let mut result = SERVICE_STATUS::default();
        if unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut result) } == 0 {
            let code = last_code();
            if code == ERROR_SERVICE_NOT_ACTIVE {
                return Ok(());
            }
            return Err(win_error(code));
        }
    }
    wait(service, SERVICE_STOPPED)
}

fn wait(service: &Sc, desired: SERVICE_STATUS_CURRENT_STATE) -> Result<(), HalError> {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let status = query(service)?;
        if status.dwCurrentState == desired {
            return Ok(());
        }
        if Instant::now() >= deadline
            || !matches!(
                status.dwCurrentState,
                SERVICE_STOP_PENDING | SERVICE_START_PENDING
            )
        {
            return Err(HalError::Backend(format!(
                "service state {} did not reach {desired}",
                status.dwCurrentState
            )));
        }
        thread::sleep(Duration::from_millis(75));
    }
}

pub(super) struct Sc(pub(super) SC_HANDLE);
impl Drop for Sc {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}
pub(super) fn connect() -> Result<Sc, HalError> {
    let scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        Err(last_error())
    } else {
        Ok(Sc(scm))
    }
}
pub(super) fn open(scm: &Sc, name: &str, access: u32) -> Result<Option<Sc>, HalError> {
    let name = wide(name);
    let service = unsafe { OpenServiceW(scm.0, name.as_ptr(), access) };
    if !service.is_null() {
        return Ok(Some(Sc(service)));
    }
    if last_code() == ERROR_SERVICE_DOES_NOT_EXIST {
        Ok(None)
    } else {
        Err(last_error())
    }
}
fn query(service: &Sc) -> Result<SERVICE_STATUS_PROCESS, HalError> {
    let mut state = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0;
    if unsafe {
        QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            (&mut state as *mut SERVICE_STATUS_PROCESS).cast(),
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    } == 0
    {
        return Err(last_error());
    }
    Ok(state)
}

pub(super) struct JournalGuard(OwnedHandle);
impl Drop for JournalGuard {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0.as_raw_handle());
        }
    }
}
pub(super) fn lock_journal() -> Result<JournalGuard, HalError> {
    let handle = unsafe { CreateMutexW(null(), 0, w!(r"Global\LegionRust.PausedServices")) };
    if handle.is_null() {
        return Err(last_error());
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    if matches!(
        unsafe { WaitForSingleObject(handle.as_raw_handle(), 1000) },
        WAIT_OBJECT_0 | WAIT_ABANDONED
    ) {
        Ok(JournalGuard(handle))
    } else {
        Err(HalError::Conflict)
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}
fn backend(error: io::Error) -> HalError {
    HalError::Backend(error.to_string())
}
fn last_code() -> u32 {
    unsafe { windows_sys::Win32::Foundation::GetLastError() }
}
pub(super) fn last_error() -> HalError {
    win_error(last_code())
}
fn win_error(code: u32) -> HalError {
    if code == ERROR_ACCESS_DENIED {
        HalError::AccessDenied
    } else {
        backend(io::Error::from_raw_os_error(code as i32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fn_service_is_read_only_and_confirmed_services_are_allowlisted() {
        let allowed = blocking_services().collect::<std::collections::BTreeSet<_>>();
        assert_eq!(allowed.len(), 7);
        assert!(allowed.contains("ImControllerService"));
        assert!(allowed.contains("LenovoLightingService"));
        assert!(!allowed.contains(FN));
        assert!(!allowed.contains("Spooler"));
        assert!(matches!(
            manage(ConflictSuite::FnKeys, true),
            Err(HalError::Unsupported)
        ));
        assert!(matches!(
            manage(ConflictSuite::FnKeys, false),
            Err(HalError::Unsupported)
        ));
        assert!(matches!(
            manage(ConflictSuite::Vantage, false),
            Err(HalError::Unsupported)
        ));
    }

    #[test]
    fn bghelper_requires_lenovo_or_vantage_path() {
        assert!(matches_suite_image(
            "bghelper.exe",
            r"c:\program files (x86)\lenovo\vantageservice\bghelper.exe"
        ));
        assert!(!matches_suite_image(
            "bghelper.exe",
            r"c:\users\alice\appdata\local\other\bghelper.exe"
        ));
        assert!(matches_suite_image(
            "lztray.exe",
            r"d:\legionzone\lztray.exe"
        ));
    }
}
