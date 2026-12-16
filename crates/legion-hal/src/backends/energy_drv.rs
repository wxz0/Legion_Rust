use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    ptr::null_mut,
    time::Duration,
};

use legion_common::{DriverStatus, HalError};
use windows_sys::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
    Storage::FileSystem::{FILE_READ_DATA, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_DATA},
    System::IO::DeviceIoControl,
};

use super::power::power_status;

mod battery;
mod keyboard;
mod settings;

const BATTERY_CHARGE_MODE: u32 = 0x8310_20f8;
const READ_CHARGE_MODE: u32 = 0xff;
const CONSERVATION: u32 = 0x20;
const RAPID: u32 = 0x04;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ChargeMode {
    Normal,
    Conservation,
    Rapid,
}

pub struct EnergyDriver(File);

impl EnergyDriver {
    pub fn open() -> Result<Self, HalError> {
        OpenOptions::new()
            .access_mode(FILE_READ_DATA | FILE_WRITE_DATA)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(r"\\.\EnergyDrv")
            .map(Self)
            .map_err(map_io)
    }

    pub fn health() -> DriverStatus {
        match Self::open() {
            Ok(_) => DriverStatus::Ready,
            Err(error) => DriverStatus::from(&error),
        }
    }

    pub fn conservation(&self) -> Result<bool, HalError> {
        Ok(self.battery_mode()? == ChargeMode::Conservation)
    }

    pub fn charge_modes(&self) -> Result<(bool, bool), HalError> {
        let mode = self.battery_mode()?;
        Ok((mode == ChargeMode::Conservation, mode == ChargeMode::Rapid))
    }

    fn battery_mode(&self) -> Result<ChargeMode, HalError> {
        let power = power_status()?;
        if power.BatteryFlag == u8::MAX || power.BatteryFlag & 0x80 != 0 {
            return Err(HalError::Unsupported);
        }
        self.charge_mode()
    }

    pub fn set_conservation(&self, enabled: bool) -> Result<bool, HalError> {
        self.set_preference(ChargeMode::Conservation, enabled)
    }

    pub fn set_rapid_charge(&self, enabled: bool) -> Result<bool, HalError> {
        self.set_preference(ChargeMode::Rapid, enabled)
    }

    fn set_preference(&self, mode: ChargeMode, enabled: bool) -> Result<bool, HalError> {
        let previous = self.battery_mode()?;
        if (previous == mode) == enabled {
            return Ok(enabled);
        }
        let target = if enabled { mode } else { ChargeMode::Normal };
        if let Err(error) = self.apply(target) {
            if self.charge_mode().ok() != Some(previous)
                && let Err(restore) = self.apply(previous)
            {
                tracing::warn!(%restore, "could not restore prior battery mode");
            }
            return Err(error);
        }
        Ok(enabled)
    }

    fn charge_mode(&self) -> Result<ChargeMode, HalError> {
        let flags = self.command(READ_CHARGE_MODE)?;
        match (flags & CONSERVATION != 0, flags & RAPID != 0) {
            (true, false) => Ok(ChargeMode::Conservation),
            (false, true) => Ok(ChargeMode::Rapid),
            (false, false) => Ok(ChargeMode::Normal),
            (true, true) => Err(HalError::Backend(
                "EnergyDrv reported conflicting charge modes".into(),
            )),
        }
    }

    fn apply(&self, mode: ChargeMode) -> Result<(), HalError> {
        let commands = match mode {
            ChargeMode::Normal => [0x05, 0x08],
            ChargeMode::Conservation => [0x08, 0x03],
            ChargeMode::Rapid => [0x05, 0x07],
        };
        for command in commands {
            self.command(command)?;
        }
        for _ in 0..10 {
            if self.charge_mode()? == mode {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(HalError::Backend(
            "battery mode readback did not match".into(),
        ))
    }

    fn command(&self, input: u32) -> Result<u32, HalError> {
        self.dword_command(BATTERY_CHARGE_MODE, input, input == READ_CHARGE_MODE)
    }

    fn dword_command(&self, code: u32, input: u32, read: bool) -> Result<u32, HalError> {
        let mut output = 0u32;
        let mut returned = 0;
        // EnergyDrv uses one DWORD in and one DWORD out for this buffered IOCTL.
        let result = unsafe {
            DeviceIoControl(
                self.0.as_raw_handle(),
                code,
                (&raw const input).cast(),
                4,
                (&raw mut output).cast(),
                4,
                &mut returned,
                null_mut(),
            )
        };
        if result == 0 {
            return Err(map_io(io::Error::last_os_error()));
        }
        if read && returned != 4 {
            return Err(HalError::Backend(
                "invalid EnergyDrv response length".into(),
            ));
        }
        Ok(output)
    }
}

fn map_io(error: io::Error) -> HalError {
    match error.raw_os_error().map(|code| code as u32) {
        Some(ERROR_ACCESS_DENIED) => HalError::AccessDenied,
        Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => HalError::Unsupported,
        _ => HalError::Backend(error.to_string()),
    }
}
