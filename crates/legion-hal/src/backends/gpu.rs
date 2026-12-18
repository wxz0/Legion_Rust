use super::{
    display,
    nvapi::{Gpu, GpuReadings, NvApi, PowerState},
    power::power_status,
};
use legion_common::{DiscreteGpu, GpuProcess, GpuRuntimeState as State, HalError};
mod oc;
pub use oc::NvApiGpuOc;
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
    if matches!(power, Some(PowerState::Awake | PowerState::Idle))
        && device_power(&device.id).ok() == Some(PowerDeviceD0)
    {
        api.read_power_and_memory(gpu, &mut metrics);
    }
    status.processes = api.processes(gpu);
    status.state = state_for(&device, power, api.connected_displays(gpu), &status);
    (status, metrics)
}

/// Optional game-detection hint. Never initialize the vendor API without confirmed AC/D0.
/// A second gate avoids querying a device after a power-state change during initialization.
pub fn active_processes_without_wake() -> Option<Vec<GpuProcess>> {
    let ids = card_ids().ok()?;
    let [id] = ids.as_slice() else { return None };
    let ready = || {
        let ac = power_status().ok().map(|status| status.ACLineStatus);
        ac == Some(1) && can_query_processes(ac, device_power(id).ok())
    };
    active_processes_if_ready(ready, NvApi::open, |api| {
        let gpu = api.single_gpu()?;
        ready().then(|| api.processes(gpu)).flatten()
    })
}

fn can_query_processes(ac: Option<u8>, power: Option<i32>) -> bool {
    ac == Some(1) && power == Some(PowerDeviceD0)
}

fn active_processes_if_ready<T, R>(
    ready: impl Fn() -> bool,
    open: impl FnOnce() -> Option<T>,
    query: impl FnOnce(T) -> Option<R>,
) -> Option<R> {
    if !ready() {
        return None;
    }
    let api = open()?;
    if !ready() {
        return None;
    }
    query(api)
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

    #[test]
    #[ignore = "read-only hardware check; run once in D0 and once in D3"]
    fn overlay_gpu_readings_respect_hardware_power() {
        let device = find_device().expect("a unique NVIDIA GPU");
        let mut api = None;
        let (_, metrics) = sample(&mut api);
        if device.power == PowerDeviceD3 {
            assert!(api.is_none());
            assert_eq!(device_power(&device.id).ok(), Some(PowerDeviceD3));
            assert_eq!(metrics.power_mw, None);
            assert_eq!(metrics.vram_percent, None);
        }
        println!(
            "Power state {}: {:?} W, {:?}% VRAM",
            device.power,
            metrics.power_mw.map(|mw| f64::from(mw) / 1000.0),
            metrics.vram_percent
        );
    }
}

#[cfg(test)]
mod game_detection_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn no_vendor_initialization_for_battery_d3_or_unknown() {
        for input in [
            (Some(1), Some(PowerDeviceD3)),
            (Some(0), Some(PowerDeviceD0)),
            (None, Some(PowerDeviceD0)),
            (Some(1), None),
        ] {
            assert_eq!(
                active_processes_if_ready(
                    || can_query_processes(input.0, input.1),
                    || -> Option<()> { panic!("must not initialize NVAPI") },
                    |()| Some(1)
                ),
                None
            );
        }
    }

    #[test]
    fn rechecks_after_driver_open_and_queries_only_while_ready() {
        let ready = Cell::new(true);
        assert_eq!(
            active_processes_if_ready(
                || ready.get(),
                || {
                    ready.set(false);
                    Some(())
                },
                |()| -> Option<u32> { panic!("power was lost") }
            ),
            None
        );
        assert_eq!(
            active_processes_if_ready(|| true, || Some(()), |()| Some(1)),
            Some(1)
        );
    }

    #[test]
    #[ignore = "read-only check of actual AC/dGPU PnP state; never initializes NVAPI"]
    fn read_native_power_gate() {
        let ids = card_ids().unwrap_or_default();
        let [id] = ids.as_slice() else {
            println!("No unique NVIDIA dGPU; would not initialize NVAPI");
            return;
        };
        let ac = power_status().ok().map(|status| status.ACLineStatus);
        let power = device_power(id).ok();
        let permits_read = can_query_processes(ac, power);
        if !permits_read {
            assert_eq!(
                active_processes_if_ready(
                    || can_query_processes(ac, power),
                    || -> Option<()> { panic!("unsafe power state") },
                    |()| Some(1)
                ),
                None
            );
        }
        if power == Some(PowerDeviceD3) {
            assert!(active_processes_without_wake().is_none());
            assert_eq!(device_power(id).ok(), Some(PowerDeviceD3));
            println!("Actual dGPU stayed in D3 before/after the guarded query");
        } else {
            println!(
                "AC={ac:?}, cached dGPU power={power:?}, process query permitted={permits_read}; no D3 check on this run"
            );
        }
    }
}
