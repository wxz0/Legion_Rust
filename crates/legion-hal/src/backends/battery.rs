use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
    ptr::{null, null_mut},
};

use legion_common::BatteryHealth;
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{
        CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
        CM_Get_Device_Interface_ListW, CR_BUFFER_SMALL, CR_SUCCESS,
    },
    Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE},
    System::{IO::DeviceIoControl, Power::*},
};

/// Read the first system battery pack. Excludes UPS batteries and never sends a set IOCTL.
pub fn read() -> Option<BatteryHealth> {
    interface_paths()?
        .split(|unit| *unit == 0)
        .take_while(|path| !path.is_empty())
        .find_map(|path| {
            let file = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(OsString::from_wide(path))
                .ok()?;
            let tag: u32 = query(&file, IOCTL_BATTERY_QUERY_TAG, &0u32)?;
            if tag == BATTERY_TAG_INVALID {
                return None;
            }
            let info: BATTERY_INFORMATION = query(
                &file,
                IOCTL_BATTERY_QUERY_INFORMATION,
                &BATTERY_QUERY_INFORMATION {
                    BatteryTag: tag,
                    InformationLevel: BatteryInformation,
                    AtRate: 0,
                },
            )?;
            if info.Capabilities & BATTERY_SYSTEM_BATTERY == 0
                || info.Capabilities & BATTERY_IS_SHORT_TERM != 0
            {
                return None;
            }
            let status = query(
                &file,
                IOCTL_BATTERY_QUERY_STATUS,
                &BATTERY_WAIT_STATUS {
                    BatteryTag: tag,
                    Timeout: 0,
                    ..Default::default()
                },
            );
            let result = readings(info, status);
            (result != BatteryHealth::default()).then_some(result)
        })
}

fn readings(info: BATTERY_INFORMATION, status: Option<BATTERY_STATUS>) -> BatteryHealth {
    let absolute = info.Capabilities & BATTERY_CAPACITY_RELATIVE == 0;
    let capacity =
        |value| (absolute && value != 0 && value != BATTERY_UNKNOWN_CAPACITY).then_some(value);
    BatteryHealth {
        designed_mwh: capacity(info.DesignedCapacity),
        full_charge_mwh: capacity(info.FullChargedCapacity),
        cycle_count: (info.CycleCount != 0 && info.CycleCount != u32::MAX)
            .then_some(info.CycleCount),
        rate_mw: status
            .map(|status| status.Rate)
            .filter(|rate| absolute && *rate != BATTERY_UNKNOWN_RATE as i32),
        ..Default::default()
    }
}

fn interface_paths() -> Option<Vec<u16>> {
    // The interface list may grow during enumeration. Retry only if the buffer became too small.
    for _ in 0..3 {
        let mut len = 0;
        let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
        // Configuration Manager writes the number of UTF-16 elements that the MULTI_SZ requires.
        if unsafe {
            CM_Get_Device_Interface_List_SizeW(&mut len, &GUID_DEVICE_BATTERY, null(), flags)
        } != CR_SUCCESS
            || len == 0
        {
            return None;
        }
        let mut paths = vec![0; len as usize];
        match unsafe {
            CM_Get_Device_Interface_ListW(
                &GUID_DEVICE_BATTERY,
                null(),
                paths.as_mut_ptr(),
                len,
                flags,
            )
        } {
            CR_SUCCESS => return Some(paths),
            CR_BUFFER_SMALL => continue,
            _ => return None,
        }
    }
    None
}

fn query<I, O: Default>(file: &File, code: u32, input: &I) -> Option<O> {
    let mut output = O::default();
    let mut written = 0;
    let output_size = size_of::<O>() as u32;
    // Each call uses the matching Windows ABI structures. DeviceIoControl borrows both
    // buffers synchronously, and the driver must return the full output before it is used.
    let success = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            code,
            (input as *const I).cast(),
            size_of::<I>() as u32,
            (&raw mut output).cast(),
            output_size,
            &mut written,
            null_mut(),
        )
    };
    (success != 0 && written == output_size).then_some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_signed_power_and_drops_unknown_capacity_or_cycle_values() {
        let info = BATTERY_INFORMATION {
            DesignedCapacity: 80_000,
            FullChargedCapacity: BATTERY_UNKNOWN_CAPACITY,
            ..Default::default()
        };
        assert_eq!(
            readings(
                info,
                Some(BATTERY_STATUS {
                    Rate: -12_250,
                    ..Default::default()
                })
            ),
            BatteryHealth {
                designed_mwh: Some(80_000),
                rate_mw: Some(-12_250),
                ..Default::default()
            },
        );
        assert_eq!(
            readings(info, Some(BATTERY_STATUS::default())).rate_mw,
            Some(0)
        );
        assert_eq!(
            readings(
                info,
                Some(BATTERY_STATUS {
                    Rate: BATTERY_UNKNOWN_RATE as i32,
                    ..Default::default()
                })
            )
            .rate_mw,
            None
        );
    }

    #[test]
    fn relative_battery_values_are_not_mislabelled_as_physical_units() {
        let info = BATTERY_INFORMATION {
            Capabilities: BATTERY_CAPACITY_RELATIVE,
            DesignedCapacity: 100,
            FullChargedCapacity: 90,
            CycleCount: 17,
            ..Default::default()
        };
        assert_eq!(
            readings(info, Some(BATTERY_STATUS::default())),
            BatteryHealth {
                cycle_count: Some(17),
                ..Default::default()
            }
        );
    }
}
