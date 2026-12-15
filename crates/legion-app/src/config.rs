use std::{ffi::OsStr, io, mem::size_of_val, os::windows::ffi::OsStrExt, ptr::null_mut};

use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey,
        RegCreateKeyW, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    },
};

const PREFS: &str = r"Software\LegionRust";
const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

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
