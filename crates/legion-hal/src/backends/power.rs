use std::io;

use legion_common::HalError;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

pub fn power_status() -> Result<SYSTEM_POWER_STATUS, HalError> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // The structure is writable and covers the complete Win32 output.
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return Err(HalError::Backend(io::Error::last_os_error().to_string()));
    }
    Ok(status)
}
