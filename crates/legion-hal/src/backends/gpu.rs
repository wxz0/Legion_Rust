use super::{
    display,
    nvapi::{Gpu, GpuReadings, NvApi, PowerState},
    power::power_status,
};
use legion_common::{DiscreteGpu, GpuRuntimeState as State, HalError};
use std::{os::windows::process::CommandExt, process::Command, thread, time::Duration};
use windows_sys::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                CM_GETIDLIST_FILTER_CLASS, CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_PropertyW,
                CM_Get_DevNode_Status, CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW,
                CM_Locate_DevNodeW, CR_SUCCESS, DN_STARTED,
            },
            Properties::{DEVPKEY_Device_PowerData, DEVPROP_TYPE_BINARY},
        },
        System::{
            Power::{CM_POWER_DATA, PowerDeviceD0, PowerDeviceD3},
            SystemInformation::GetSystemDirectoryW,
            Threading::CREATE_NO_WINDOW,
        },
    },
    w,
};

struct Device {
    id: String,
    monitor: bool,
    power: i32,
}

pub(super) fn sample(api: &mut Option<Option<NvApi>>) -> (DiscreteGpu, GpuReadings) {
    let (mut status, mut metrics) = (
        DiscreteGpu {
            state: State::Unavailable,
            processes: None,
        },
        GpuReadings::default(),
    );
    let Ok(device) = find_device() else {
        return (status, metrics);
    };
    if device.monitor {
        status.state = State::MonitorConnected;
    } else if device.power == PowerDeviceD3 {
        status.state = State::PoweredOff;
    }
    if device.power != PowerDeviceD0 {
        // No driver loading or queries against an OS-suspended or unknown device.
        return (status, metrics);
    }
    let Some(api) = api.get_or_insert_with(NvApi::open).as_ref() else {
        return (status, metrics);
    };
    let Some(gpu) = api.single_gpu() else {
        return (status, metrics);
    };
    let power = api.power_state(gpu);
    if matches!(power, Some(PowerState::Asleep)) {
        if !device.monitor {
            status.state = State::PoweredOff;
        }
        return (status, metrics);
    }
    // An active CCD route identifies a card already driving a screen. In headless Hybrid, don't
    // fall back to telemetry when the firmware can't give a positive awake answer.
    if power.is_none() && !device.monitor {
        return (status, metrics);
    }
    metrics = api.readings(gpu);
    status.processes = api.processes(gpu);
    status.state = state_for(&device, power, api.connected_displays(gpu), &status);
    (status, metrics)
}

fn state_for(
    device: &Device,
    power: Option<PowerState>,
    connectors: Option<u32>,
    status: &DiscreteGpu,
) -> State {
    if device.monitor || connectors.is_some_and(|count| count > 0) {
        State::MonitorConnected
    } else if device.power == PowerDeviceD3 || matches!(power, Some(PowerState::Asleep)) {
        State::PoweredOff
    } else if device.power != PowerDeviceD0 || connectors.is_none() {
        State::Unavailable
    } else if matches!(power, Some(PowerState::Awake))
        || status
            .processes
            .as_ref()
            .is_some_and(|list| !list.is_empty())
    {
        State::Active
    } else if matches!(power, Some(PowerState::Idle)) {
        State::Inactive
    } else {
        State::Unavailable
    }
}

pub fn restart() -> Result<(), HalError> {
    if power_status()?.ACLineStatus != 1 {
        return Err(HalError::RequiresAc);
    }
    let device = find_device()?;
    if device.monitor || device.power != PowerDeviceD0 {
        return Err(HalError::Conflict);
    }
    if !nvidia_pnp_id(&device.id) {
        return Err(HalError::Unsupported);
    }
    // Positive awake + zero hardware connectors must both be confirmed at command execution.
    let api = NvApi::open().ok_or(HalError::Unsupported)?;
    let gpu: Gpu = api.single_gpu().ok_or(HalError::Unsupported)?;
    if !matches!(
        api.power_state(gpu),
        Some(PowerState::Awake | PowerState::Idle)
    ) || api.connected_displays(gpu) != Some(0)
    {
        return Err(HalError::Conflict);
    }
    drop(api);
    let current = find_device()?;
    if current.id != device.id || current.monitor || current.power != PowerDeviceD0 {
        return Err(HalError::Conflict);
    }
    let mut directory = [0u16; 260];
    let len =
        unsafe { GetSystemDirectoryW(directory.as_mut_ptr(), directory.len() as u32) } as usize;
    if len == 0 || len >= directory.len() {
        return Err(HalError::Unsupported);
    }
    let exe =
        std::path::PathBuf::from(String::from_utf16_lossy(&directory[..len])).join("pnputil.exe");
    let output = Command::new(exe)
        .arg("/restart-device")
        .arg(&device.id)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|error| HalError::Backend(error.to_string()))?;
    if !output.status.success() {
        return Err(HalError::Backend(format!(
            "PnPUtil failed: {}",
            output.status
        )));
    }
    for _ in 0..10 {
        if card_ids().is_ok_and(|ids| ids.len() == 1 && ids[0] == device.id)
            && device_power(&device.id).is_ok()
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(200));
    }
    Err(HalError::Backend(
        "dGPU did not return as a started device".into(),
    ))
}

/// Validate the Windows topology without initializing NVAPI or querying metrics.
pub(super) fn ensure_eject_safe() -> Result<(), HalError> {
    let ids = card_ids()?;
    if ids.is_empty() {
        return Ok(()); // A GPU not present in the devnode list is already unavailable to Windows.
    }
    let device = find_device()?;
    if device.monitor {
        Err(HalError::Conflict)
    } else {
        Ok(())
    }
}

fn find_device() -> Result<Device, HalError> {
    let mut ids = card_ids()?;
    if ids.len() != 1 {
        return Err(HalError::Unsupported);
    }
    let id = ids.pop().ok_or(HalError::Unsupported)?;
    let mut monitor = false;
    let canonical = id.to_ascii_uppercase().replace('\\', "#");
    let prefix = format!(r"\\?\{canonical}#");
    for path in display::active_paths()? {
        let adapter = display::adapter_interface(path.targetInfo.adapterId)?;
        if adapter.to_ascii_uppercase().starts_with(&prefix) {
            monitor = true;
            break;
        }
    }
    let power = device_power(&id).unwrap_or(0);
    Ok(Device { id, monitor, power })
}

fn card_ids() -> Result<Vec<String>, HalError> {
    let filter = w!("{4D36E968-E325-11CE-BFC1-08002BE10318}"); // GUID_DEVCLASS_DISPLAY
    let flags = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    for _ in 0..3 {
        let mut size = 0;
        if unsafe { CM_Get_Device_ID_List_SizeW(&mut size, filter, flags) } != CR_SUCCESS
            || !(1..=65_536).contains(&size)
        {
            break;
        }
        let mut ids = vec![0; size as usize];
        if unsafe { CM_Get_Device_ID_ListW(filter, ids.as_mut_ptr(), size, flags) } == CR_SUCCESS {
            return Ok(ids
                .split(|c| *c == 0)
                .take_while(|id| !id.is_empty())
                .map(String::from_utf16_lossy)
                .filter(|id| nvidia_pnp_id(id))
                .collect());
        }
    }
    Err(HalError::Unsupported)
}

fn nvidia_pnp_id(id: &str) -> bool {
    // Exactly one non-pattern PCI instance, NVIDIA vendor, four hex device ID characters.
    let id = id.to_ascii_uppercase();
    let Some((hardware, instance)) = id
        .strip_prefix(r"PCI\VEN_10DE&DEV_")
        .and_then(|id| id.split_once('\\'))
    else {
        return false;
    };
    let Some(dev) = hardware.get(..4) else {
        return false;
    };
    dev.bytes().all(|b| b.is_ascii_hexdigit())
        && (hardware.len() == 4 || hardware[4..].starts_with('&'))
        && !instance.is_empty()
        && id.len() < 200
        && hardware
            .bytes()
            .chain(instance.bytes())
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'&' | b'_'))
}

fn device_power(id: &str) -> Result<i32, HalError> {
    let id: Vec<_> = id.encode_utf16().chain([0]).collect();
    let (mut node, mut status, mut problem) = (0, 0, 0);
    if unsafe { CM_Locate_DevNodeW(&mut node, id.as_ptr(), 0) } != CR_SUCCESS
        || unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, node, 0) } != CR_SUCCESS
        || status & DN_STARTED == 0
        || problem != 0
    {
        return Err(HalError::Unsupported);
    }
    let mut data = CM_POWER_DATA::default();
    let mut len = size_of::<CM_POWER_DATA>() as u32;
    let mut kind = 0;
    let result = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_PowerData,
            &mut kind,
            (&raw mut data).cast(),
            &mut len,
            0,
        )
    };
    if result != CR_SUCCESS
        || kind != DEVPROP_TYPE_BINARY
        || len != size_of::<CM_POWER_DATA>() as u32
        || data.PD_Size != len
    {
        return Err(HalError::Unsupported);
    }
    Ok(data.PD_MostRecentPowerState)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restart_accepts_only_concrete_nvidia_pci_instances() {
        assert!(nvidia_pnp_id(
            r"PCI\VEN_10DE&DEV_28E0&SUBSYS_3C5117AA&REV_A1\4&1C4856D7&0&0009"
        ));
        for id in [
            r"PCI\VEN_1002&DEV_28E0\x",
            r"PCI\VEN_10DE&DEV_ABCD",
            r"PCI\VEN_10DE&DEV_ABCD\*",
            r#"PCI\VEN_10DE&DEV_ABCD\x" & util"#,
        ] {
            assert!(!nvidia_pnp_id(id));
        }
    }
}
