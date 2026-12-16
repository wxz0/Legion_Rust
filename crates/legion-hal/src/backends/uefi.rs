use std::ptr::null_mut;

use legion_common::HalError;
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_ENVVAR_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER,
        ERROR_INVALID_FUNCTION, ERROR_NOT_ALL_ASSIGNED, ERROR_PRIVILEGE_NOT_HELD, GetLastError,
        HANDLE,
    },
    Security::{
        AdjustTokenPrivileges, ImpersonateSelf, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
        RevertToSelf, SE_PRIVILEGE_ENABLED, SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES,
        TOKEN_PRIVILEGES, TOKEN_QUERY,
    },
    System::{
        Threading::{GetCurrentThread, OpenThreadToken},
        WindowsProgramming::{
            GetFirmwareEnvironmentVariableExW, SetFirmwareEnvironmentVariableExW,
        },
    },
};
use windows_sys::w;

const NAME: windows_sys::core::PCWSTR = w!("FBSWIF");
const GUID: windows_sys::core::PCWSTR = w!("{D743491E-F484-4952-A87D-8D5DD189B70C}");
const ATTRIBUTES: u32 = 0x7;

pub fn flip_to_start() -> Result<bool, HalError> {
    let _privilege = EnvironmentPrivilege::enable()?;
    read()
}

pub fn set_flip_to_start(enabled: bool) -> Result<bool, HalError> {
    let _privilege = EnvironmentPrivilege::enable()?;
    // The transaction requires an existing, recognized variable before setting it.
    super::power_setting::update(enabled, read, |state| {
        let data = [u8::from(state), 0, 0, 0];
        // GUID and name are NUL-terminated; data points to exactly four bytes.
        let success = unsafe {
            SetFirmwareEnvironmentVariableExW(
                NAME,
                GUID,
                data.as_ptr().cast(),
                data.len() as u32,
                ATTRIBUTES,
            )
        };
        if success == 0 {
            Err(last_error())
        } else {
            Ok(())
        }
    })?;
    Ok(enabled)
}

fn read() -> Result<bool, HalError> {
    let mut data = [0u8; 4];
    let mut attrs = 0;
    // Both output buffers are valid and the data length is specified in bytes.
    let len = unsafe {
        GetFirmwareEnvironmentVariableExW(
            NAME,
            GUID,
            data.as_mut_ptr().cast(),
            data.len() as u32,
            &mut attrs,
        )
    };
    if len == 0 {
        return Err(last_error());
    }
    decode(len, attrs, data)
}

fn decode(len: u32, attrs: u32, data: [u8; 4]) -> Result<bool, HalError> {
    match (len, attrs, data) {
        (4, ATTRIBUTES, [state @ 0..=1, 0, 0, 0]) => Ok(state != 0),
        _ => Err(HalError::Unsupported),
    }
}

// Keep the privilege on this synchronous thread, not on the Agent's process token.
struct EnvironmentPrivilege(HANDLE);

impl EnvironmentPrivilege {
    fn enable() -> Result<Self, HalError> {
        // This backend runs on a dedicated blocking thread with no existing impersonation.
        unsafe {
            if ImpersonateSelf(SecurityImpersonation) == 0 {
                return Err(last_error());
            }
            let mut guard = Self(null_mut());
            if OpenThreadToken(
                GetCurrentThread(),
                TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                1,
                &mut guard.0,
            ) == 0
            {
                return Err(last_error());
            }
            let mut luid = Default::default();
            if LookupPrivilegeValueW(
                std::ptr::null(),
                w!("SeSystemEnvironmentPrivilege"),
                &mut luid,
            ) == 0
            {
                return Err(last_error());
            }
            let privileges = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            if AdjustTokenPrivileges(guard.0, 0, &privileges, 0, null_mut(), null_mut()) == 0
                || GetLastError() == ERROR_NOT_ALL_ASSIGNED
            {
                return Err(last_error());
            }
            Ok(guard)
        }
    }
}

impl Drop for EnvironmentPrivilege {
    fn drop(&mut self) {
        // The token and impersonation belong to the calling thread.
        unsafe {
            if !self.0.is_null() {
                CloseHandle(self.0);
            }
            if RevertToSelf() == 0 {
                // Never continue serving requests on a thread with unexpected credentials.
                std::process::abort();
            }
        }
    }
}

fn last_error() -> HalError {
    let code = unsafe { GetLastError() };
    match code {
        ERROR_ACCESS_DENIED | ERROR_PRIVILEGE_NOT_HELD | ERROR_NOT_ALL_ASSIGNED => {
            HalError::AccessDenied
        }
        ERROR_ENVVAR_NOT_FOUND | ERROR_INVALID_FUNCTION | ERROR_INSUFFICIENT_BUFFER => {
            HalError::Unsupported
        }
        _ => HalError::Backend(std::io::Error::from_raw_os_error(code as i32).to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_known_variable_format() {
        assert!(decode(4, 7, [1, 0, 0, 0]).unwrap());
        assert!(!decode(4, 7, [0; 4]).unwrap());
        assert!(decode(3, 7, [0; 4]).is_err());
        assert!(decode(4, 5, [0; 4]).is_err());
        assert!(decode(4, 7, [2, 0, 0, 0]).is_err());
        assert!(decode(4, 7, [0, 1, 0, 0]).is_err());
    }
}
