use std::{ffi::OsStr, io, mem::size_of_val, os::windows::ffi::OsStrExt, ptr::null_mut};

use legion_common::PowerPreset;
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    System::{
        Registry::{
            HKEY_CURRENT_USER, REG_BINARY, REG_DWORD, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD,
            RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyW, RegDeleteKeyValueW, RegGetValueW,
            RegSetKeyValueW,
        },
        Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
    },
};

const PREFS: &str = r"Software\LegionRust";
const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const PRESET_BYTES: usize = 32 * 1024;
pub const AUTO_UPDATE_CHECK_INTERVAL_SECS: u64 = 3 * 3600;
/// Random spread applied to the interval (±10%) so clients do not hit the mirrors in lockstep.
pub const AUTO_UPDATE_CHECK_JITTER_SECS: u64 = AUTO_UPDATE_CHECK_INTERVAL_SECS / 10;

/// Maps any random `seed` onto `interval ± AUTO_UPDATE_CHECK_JITTER_SECS`.
pub fn jittered_update_interval(seed: u64) -> u64 {
    let span = AUTO_UPDATE_CHECK_JITTER_SECS * 2 + 1;
    AUTO_UPDATE_CHECK_INTERVAL_SECS - AUTO_UPDATE_CHECK_JITTER_SECS + seed % span
}

pub fn power_presets() -> io::Result<Vec<PowerPreset>> {
    let mut data = vec![0u8; PRESET_BYTES];
    let mut size = data.len() as u32;
    // RegGetValueW writes at most size bytes to the provided binary buffer.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(PREFS).as_ptr(),
            wide("PowerPresets").as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(Vec::new());
    }
    check(status)?;
    serde_json::from_slice(&data[..size as usize]).map_err(io::Error::other)
}

pub fn edit_power_presets(
    edit: impl FnOnce(&mut Vec<PowerPreset>),
) -> io::Result<Vec<PowerPreset>> {
    let _guard = PresetLock::acquire()?;
    let mut presets = power_presets()?;
    edit(&mut presets);
    let bytes = serde_json::to_vec(&presets).map_err(io::Error::other)?;
    if bytes.len() > PRESET_BYTES {
        return Err(io::Error::other("power preset storage is full"));
    }
    set_value(PREFS, "PowerPresets", REG_BINARY, &bytes)?;
    Ok(presets)
}

struct PresetLock(HANDLE);

impl PresetLock {
    fn acquire() -> io::Result<Self> {
        // A session-local mutex serializes changes from multiple desktop windows.
        let handle = unsafe {
            CreateMutexW(
                std::ptr::null(),
                0,
                wide(r"Local\LegionRust.PowerPresets").as_ptr(),
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let result = unsafe { WaitForSingleObject(handle, 500) };
        if matches!(result, WAIT_OBJECT_0 | WAIT_ABANDONED) {
            return Ok(Self(handle));
        }
        let error = if result == WAIT_TIMEOUT {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "another window is saving presets",
            )
        } else {
            io::Error::last_os_error()
        };
        unsafe { CloseHandle(handle) };
        Err(error)
    }
}

impl Drop for PresetLock {
    fn drop(&mut self) {
        // The UI thread owns the mutex and closes its reference after writing.
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

pub fn theme() -> i32 {
    dword(PREFS, "Theme")
        .filter(|&theme| theme <= 2)
        .unwrap_or(0) as i32
}

pub fn set_theme(theme: i32) -> io::Result<()> {
    if !(0..=2).contains(&theme) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid theme"));
    }
    set_value(PREFS, "Theme", REG_DWORD, &(theme as u32).to_le_bytes())
}

pub fn system_dark() -> bool {
    dword(PERSONALIZE, "AppsUseLightTheme") == Some(0)
}

pub fn auto_check_update() -> bool {
    dword(PREFS, "AutoCheckUpdate").unwrap_or(1) != 0
}

pub fn set_auto_check_update(enabled: bool) -> io::Result<()> {
    set_value(
        PREFS,
        "AutoCheckUpdate",
        REG_DWORD,
        &u32::from(enabled).to_le_bytes(),
    )
}

pub fn skipped_update_version() -> Option<String> {
    prefs_string("SkippedUpdateVersion").filter(|version| !version.is_empty())
}

pub fn set_skipped_update_version(version: Option<&str>) -> io::Result<()> {
    match version.map(str::trim).filter(|version| !version.is_empty()) {
        Some(version) => set_string(PREFS, "SkippedUpdateVersion", version),
        None => delete_value(PREFS, "SkippedUpdateVersion"),
    }
}

pub fn last_update_check_at() -> u64 {
    prefs_string("LastUpdateCheckAt")
        .and_then(|value| value.parse().ok())
        .unwrap_or_default()
}

pub fn set_last_update_check_at(unix_secs: u64) -> io::Result<()> {
    set_string(PREFS, "LastUpdateCheckAt", &unix_secs.to_string())
}

pub fn should_auto_check_update(
    enabled: bool,
    last_check_secs: u64,
    now_secs: u64,
    interval_secs: u64,
) -> bool {
    enabled
        && (last_check_secs == 0
            || now_secs < last_check_secs
            || now_secs - last_check_secs >= interval_secs)
}

pub fn is_update_version_skipped(candidate: &str, skipped: Option<&str>) -> bool {
    skipped.is_some_and(|version| candidate.trim() == version.trim())
}

pub fn autostart() -> bool {
    // A size-only query checks whether this application's value exists.
    let mut size = 0;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(RUN).as_ptr(),
            wide("LegionRust").as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut size,
        ) == ERROR_SUCCESS
    }
}

pub fn set_autostart(enabled: bool) -> io::Result<()> {
    if enabled {
        let path = std::env::current_exe()?;
        let command = wide(path.as_os_str());
        let command: Vec<u16> = [b'"' as u16]
            .into_iter()
            .chain(command[..command.len() - 1].iter().copied())
            .chain([b'"' as u16, 0])
            .collect();
        // The string is a NUL-terminated native-endian UTF-16 buffer.
        let bytes = unsafe {
            std::slice::from_raw_parts(command.as_ptr().cast(), size_of_val(command.as_slice()))
        };
        return set_value(RUN, "LegionRust", REG_SZ, bytes);
    }
    delete_value(RUN, "LegionRust")
}

fn delete_value(key: &str, name: &str) -> io::Result<()> {
    let status =
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr()) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    check(status)
}

fn prefs_string(name: &str) -> Option<String> {
    // Three u64 SemVer components with separators need at most 62 UTF-16 units.
    let mut data = [0u16; 64];
    let mut size = size_of_val(&data) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(PREFS).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let end = data.iter().position(|&unit| unit == 0)?;
    String::from_utf16(&data[..end]).ok()
}

fn set_string(key: &str, name: &str, value: &str) -> io::Result<()> {
    let data = wide(value);
    // REG_SZ expects a NUL-terminated native-endian UTF-16 buffer.
    let bytes =
        unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), size_of_val(data.as_slice())) };
    set_value(key, name, REG_SZ, bytes)
}

fn dword(key: &str, name: &str) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of_val(&value) as u32;
    // The type constraint and byte count describe the writable DWORD.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    (status == ERROR_SUCCESS).then_some(value)
}

fn set_value(key: &str, name: &str, kind: u32, data: &[u8]) -> io::Result<()> {
    let mut handle = null_mut();
    // HKCU scopes preferences and the launch entry to the interactive user.
    unsafe {
        check(RegCreateKeyW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            &mut handle,
        ))?;
        let status = RegSetKeyValueW(
            handle,
            null_mut(),
            wide(name).as_ptr(),
            kind,
            data.as_ptr().cast(),
            data.len() as u32,
        );
        RegCloseKey(handle);
        check(status)
    }
}

fn check(status: u32) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_only_when_enabled_and_due() {
        let interval = AUTO_UPDATE_CHECK_INTERVAL_SECS;
        assert!(should_auto_check_update(true, 0, 100, interval));
        assert!(!should_auto_check_update(
            true,
            100,
            99 + interval,
            interval
        ));
        assert!(should_auto_check_update(
            true,
            100,
            100 + interval,
            interval
        ));
        assert!(should_auto_check_update(true, 100, 99, interval));
        assert!(!should_auto_check_update(false, 0, 100, interval));
    }

    #[test]
    fn jittered_interval_stays_within_ten_percent_of_three_hours() {
        let (low, high) = (3 * 3600 - 1080, 3 * 3600 + 1080);
        for seed in [0, 1, 1080, 2160, 2161, u64::MAX] {
            let value = jittered_update_interval(seed);
            assert!((low..=high).contains(&value), "{seed} -> {value}");
        }
        assert_eq!(jittered_update_interval(0), low);
        assert_eq!(jittered_update_interval(2160), high);
    }

    #[test]
    fn skip_matches_only_the_saved_version() {
        assert!(is_update_version_skipped("0.2.0", Some(" 0.2.0 ")));
        assert!(!is_update_version_skipped("0.2.1", Some("0.2.0")));
        assert!(!is_update_version_skipped("0.2.0", None));
    }
}
