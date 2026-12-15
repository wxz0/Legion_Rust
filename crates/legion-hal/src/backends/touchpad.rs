use std::{
    io,
    mem::{size_of, size_of_val},
    ptr::null_mut,
    thread,
    time::Duration,
};

use legion_common::HalError;
use windows_sys::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HANDLE,
        },
        Security::{EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
        System::{
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
            StationsAndDesktops::{
                CloseDesktop, DESKTOP_READOBJECTS, GetThreadDesktop, GetUserObjectInformationW,
                OpenInputDesktop, UOI_NAME,
            },
            Threading::{
                GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
                KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VK_CONTROL, VK_F24, VK_LWIN,
                VK_MENU, VK_RWIN, VK_SHIFT,
            },
            WindowsAndMessaging::{GetForegroundWindow, GetShellWindow, GetWindowThreadProcessId},
        },
    },
    w,
};

const STATUS_KEY: windows_sys::core::PCWSTR =
    w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\PrecisionTouchPad\Status");

pub fn locked() -> Result<bool, HalError> {
    let mut value = 0u32;
    let mut bytes = size_of_val(&value) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            STATUS_KEY,
            w!("Enabled"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut bytes,
        )
    };
    match status {
        0 if bytes == size_of::<u32>() as u32 => Ok(decode_enabled(value)),
        ERROR_ACCESS_DENIED => Err(HalError::AccessDenied),
        0 | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Err(HalError::Unsupported),
        _ => Err(HalError::Backend(format!(
            "could not read Precision Touchpad Enabled: Win32 {status}"
        ))),
    }
}

fn decode_enabled(value: u32) -> bool {
    value == 0
}

pub fn set_locked(target: bool) -> Result<bool, HalError> {
    if locked()? == target {
        return Ok(target);
    }
    if super::power::power_status()?.ACLineStatus != 1 {
        return Err(HalError::RequiresAc);
    }
    verify_desktop()?;
    if [VK_CONTROL, VK_LWIN, VK_RWIN, VK_SHIFT, VK_MENU, VK_F24]
        .into_iter()
        .any(|key| unsafe { GetAsyncKeyState(i32::from(key)) } < 0)
    {
        return Err(HalError::Conflict);
    }
    if locked()? == target {
        return Ok(target);
    }
    let keys = [VK_CONTROL, VK_LWIN, VK_F24];
    let batch = [
        input(keys[0], false),
        input(keys[1], false),
        input(keys[2], false),
        input(keys[2], true),
        input(keys[1], true),
        input(keys[0], true),
    ];
    let count = unsafe {
        SendInput(
            batch.len() as u32,
            batch.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    } as usize;
    if count != batch.len() {
        let error = io::Error::last_os_error();
        // Release only our own key-downs already delivered; never send a second toggle.
        let held = count.min(batch.len().saturating_sub(count));
        if held > 0 {
            let released = unsafe {
                SendInput(
                    held as u32,
                    batch[batch.len() - held..].as_ptr(),
                    size_of::<INPUT>() as i32,
                )
            };
            if released != held as u32 {
                return Err(HalError::Backend(
                    "Precision Touchpad input was partial; modifier release could not be confirmed"
                        .into(),
                ));
            }
        }
        return Err(HalError::Backend(format!(
            "Precision Touchpad input was incomplete ({count}/6; {error})"
        )));
    }
    for _ in 0..20 {
        if locked()? == target {
            return Ok(target);
        }
        thread::sleep(Duration::from_millis(50));
    }
    // A delayed toggle is possible. Blindly retrying or attempting a second toggle could invert it.
    Err(HalError::Backend(
        "Precision Touchpad did not report the requested state after the shortcut".into(),
    ))
}

fn input(key: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: 0,
                dwFlags: (if up { KEYEVENTF_KEYUP } else { 0 })
                    | (if key == VK_LWIN {
                        KEYEVENTF_EXTENDEDKEY
                    } else {
                        0
                    }),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn verify_desktop() -> Result<(), HalError> {
    let interactive = unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop.is_null() {
            return Err(HalError::AccessDenied);
        }
        let is_default = default_desktop(desktop);
        CloseDesktop(desktop);
        is_default
            && default_desktop(GetThreadDesktop(GetCurrentThreadId()))
            && !GetForegroundWindow().is_null()
    };
    if !interactive || !same_user_as_shell()? {
        return Err(HalError::AccessDenied);
    }
    Ok(())
}

unsafe fn default_desktop(desktop: HANDLE) -> bool {
    let mut name = [0u16; 32];
    let mut needed = 0;
    let ok = unsafe {
        GetUserObjectInformationW(
            desktop,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            size_of_val(&name) as u32,
            &mut needed,
        )
    } != 0;
    ok && name[..8] == [68, 101, 102, 97, 117, 108, 116, 0] // "Default\0"
}

fn same_user_as_shell() -> Result<bool, HalError> {
    let mut pid = 0;
    let shell = unsafe { GetShellWindow() };
    if shell.is_null() || unsafe { GetWindowThreadProcessId(shell, &mut pid) } == 0 || pid == 0 {
        return Err(HalError::AccessDenied);
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(HalError::AccessDenied);
    }
    let process = Handle(process);
    let current = process_token(unsafe { GetCurrentProcess() })?;
    let shell = process_token(process.0)?;
    // Use pointer-aligned storage and keep both buffers alive while comparing the returned SIDs.
    let mut a = [0usize; 32];
    let mut b = [0usize; 32];
    let sid_a = token_user(&current, &mut a)?;
    let sid_b = token_user(&shell, &mut b)?;
    Ok(unsafe { EqualSid(sid_a.User.Sid, sid_b.User.Sid) } != 0)
}

fn process_token(process: HANDLE) -> Result<Handle, HalError> {
    let mut token = null_mut();
    (unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } != 0)
        .then(|| Handle(token))
        .ok_or(HalError::AccessDenied)
}

fn token_user<'a>(token: &Handle, buffer: &'a mut [usize]) -> Result<&'a TOKEN_USER, HalError> {
    let mut returned = 0;
    if unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of_val(buffer) as u32,
            &mut returned,
        )
    } == 0
        || (returned as usize) < size_of::<TOKEN_USER>()
    {
        return Err(HalError::AccessDenied);
    }
    Ok(unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_dword_zero_means_locked() {
        assert!(decode_enabled(0));
        assert!(!decode_enabled(1));
        assert!(!decode_enabled(u32::MAX));
    }
}
