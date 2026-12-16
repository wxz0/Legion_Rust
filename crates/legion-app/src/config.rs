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
    // This removes only our own per-user startup entry.
    let status = unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            wide(RUN).as_ptr(),
            wide("LegionRust").as_ptr(),
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    check(status)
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
