use super::{
    display,
    nvapi::{Gpu, NvApi, PowerState},
    nvml::Nvml,
    power::power_status,
};
use legion_common::{DiscreteGpu, GpuProcess, GpuRuntimeState as State, HalError};
mod oc;
pub use oc::NvApiGpuOc;
use std::{
    os::windows::{ffi::OsStrExt, process::CommandExt},
    process::Command,
    thread,
    time::Duration,
};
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
        Foundation::{FreeLibrary, HMODULE},
        System::{
            LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Power::{CM_POWER_DATA, PowerDeviceD0, PowerDeviceD3},
            SystemInformation::GetSystemDirectoryW,
            Threading::CREATE_NO_WINDOW,
        },
    },
    w,
};

pub(super) struct SystemLibrary(pub(super) HMODULE);

impl SystemLibrary {
    pub(super) fn load(name: impl AsRef<std::ffi::OsStr>) -> Option<Self> {
        let wide: Vec<_> = name.as_ref().encode_wide().chain([0]).collect();
        // Only system DLL names or absolute paths to the installed NVIDIA driver.
        let module = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            None
        } else {
            Some(Self(module))
        }
    }
}

impl Drop for SystemLibrary {
    fn drop(&mut self) {
        // This handle owns one successful LoadLibraryExW reference.
        unsafe { FreeLibrary(self.0) };
    }
}

struct Device {
    id: String,
    monitor: bool,
    power: i32,
}

#[derive(Default, Debug)]
pub(super) struct GpuReadings {
    pub celsius: Option<i32>,
    pub percent: Option<u8>,
    pub mhz: Option<u32>,
    pub power_mw: Option<u32>,
    pub vram_percent: Option<u8>,
    pub vram_used_mb: Option<u32>,
    pub vram_total_mb: Option<u32>,
}

pub(super) fn vram(total_bytes: u64, used_bytes: u64) -> Option<(u8, u32, u32)> {
    const MIB: u64 = 1024 * 1024;
    let total_mb = u32::try_from(total_bytes / MIB).ok()?;
    if total_mb == 0 || used_bytes > total_bytes {
        return None;
    }
    let percent = (used_bytes * 100 / total_bytes) as u8;
    Some((percent, (used_bytes / MIB) as u32, total_mb))
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SampleRequest {
    pub metrics: bool,
    pub power: bool,
    pub processes: bool,
}

impl SampleRequest {
    pub const fn any(self) -> bool {
        self.metrics || self.power || self.processes
    }
}

#[derive(Default)]
pub(super) struct Sampler {
    nvapi: Option<Option<NvApi>>,
    nvml: Option<Option<Nvml>>,
}

impl Sampler {
    pub fn sample(&mut self, request: SampleRequest) -> (Option<DiscreteGpu>, GpuReadings) {
        if !request.any() {
            *self = Self::default();
            return (None, GpuReadings::default());
        }
        self.sample_device(find_device().ok(), request)
    }

    fn sample_device(
        &mut self,
        device: Option<Device>,
        request: SampleRequest,
    ) -> (Option<DiscreteGpu>, GpuReadings) {
        let (mut status, mut metrics) = (
            DiscreteGpu {
                state: State::Unavailable,
                processes: None,
            },
            GpuReadings::default(),
        );
        let Some(device) = device else {
            *self = Self::default();
            return (request.processes.then_some(status), metrics);
        };
        if device.monitor {
            status.state = State::MonitorConnected;
        } else if device.power == PowerDeviceD3 {
            status.state = State::PoweredOff;
        }
        if device.power != PowerDeviceD0 {
            // No driver loading or queries against an OS-suspended or unknown device.
            *self = Self::default();
            return (request.processes.then_some(status), metrics);
        }
        let ready = || device_power(&device.id).ok() == Some(PowerDeviceD0);
        let primary = self
            .nvapi
            .get_or_insert_with(NvApi::open)
            .as_ref()
            .and_then(|api| api.single_gpu().map(|gpu| (api, gpu)));
        let power = primary.and_then(|(api, gpu)| api.power_state(gpu));
        if matches!(power, Some(PowerState::Asleep)) {
            self.nvml = None;
            if !device.monitor {
                status.state = State::PoweredOff;
            }
            return (request.processes.then_some(status), metrics);
        }
        // An active CCD route identifies a card already driving a screen. In headless Hybrid, don't
        // fall back to telemetry when the firmware can't give a positive awake answer.
        if (power.is_none() && !device.monitor) || !ready() {
            self.nvml = None;
            return (request.processes.then_some(status), metrics);
        }
        if let Some((api, gpu)) = primary {
            if request.metrics {
                metrics = api.readings(gpu);
            }
            if request.processes {
                status.processes = api.processes(gpu);
                status.state = state_for(&device, power, api.connected_displays(gpu), &status);
            }
        }
        let memory = if request.metrics {
            primary.and_then(|(api, gpu)| api.memory_reading(gpu))
        } else {
            None
        };
        if !ready() {
            self.nvml = None;
            return (request.processes.then_some(status), GpuReadings::default());
        }
        let need_nvml = request.power
            || (request.metrics
                && (metrics.celsius.is_none()
                    || metrics.percent.is_none()
                    || metrics.mhz.is_none()
                    || memory.is_none()));
        if !need_nvml {
            self.nvml = None;
            metrics.complete_for(request, memory, None, || None);
            return (request.processes.then_some(status), metrics);
        }
        let opening = self.nvml.is_none();
        let ml = self.nvml.get_or_insert_with(Nvml::open).as_ref();
        if opening && !ready() {
            self.nvml = None;
            return (request.processes.then_some(status), GpuReadings::default());
        }
        let secondary = ml.and_then(Nvml::single_gpu);
        metrics.complete_for(request, memory, secondary.as_ref(), || {
            primary.and_then(|(api, gpu)| api.power_mw(gpu))
        });
        (request.processes.then_some(status), metrics)
    }
}

impl GpuReadings {
    #[cfg(test)]
    pub(super) fn complete(
        &mut self,
        memory: Option<(u8, u32, u32)>,
        ml: Option<&super::nvml::Device<'_>>,
        nvapi_power: impl FnOnce() -> Option<u32>,
    ) {
        self.complete_for(
            SampleRequest {
                metrics: true,
                power: true,
                processes: false,
            },
            memory,
            ml,
            nvapi_power,
        );
    }

    pub(super) fn complete_for(
        &mut self,
        request: SampleRequest,
        memory: Option<(u8, u32, u32)>,
        ml: Option<&super::nvml::Device<'_>>,
        nvapi_power: impl FnOnce() -> Option<u32>,
    ) {
        if request.power {
            self.power_mw = ml.and_then(|gpu| gpu.power_mw()).or_else(nvapi_power);
        }
        if request.metrics {
            self.celsius = self.celsius.or_else(|| ml?.temperature());
            self.percent = self.percent.or_else(|| ml?.utilization());
            self.mhz = self.mhz.or_else(|| ml?.clock());
            if let Some((percent, used, total)) = memory.or_else(|| ml?.memory()) {
                self.vram_percent = Some(percent);
                self.vram_used_mb = Some(used);
                self.vram_total_mb = Some(total);
            }
        }
    }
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
    fn detects_vram_use_above_four_gib_and_rejects_invalid_driver_values() {
        let gib = 1024 * 1024 * 1024;
        assert_eq!(vram(8 * gib, 5 * gib), Some((62, 5120, 8192)));
        assert_eq!(vram(8 * gib, 9 * gib), None);
        assert_eq!(vram(0, 0), None);
        assert_eq!(vram(u64::MAX, u64::MAX), None);
    }

    #[test]
    fn sleeping_unknown_or_missing_gpu_skips_both_libraries() {
        let mut sampler = Sampler::default();
        let request = SampleRequest {
            metrics: true,
            power: true,
            processes: true,
        };
        for power in [Some(PowerDeviceD3), Some(0), None] {
            let (status, metrics) = sampler.sample_device(
                power.map(|power| Device {
                    id: String::new(),
                    monitor: true,
                    power,
                }),
                request,
            );
            assert!(status.is_some());
            assert!(sampler.nvapi.is_none() && sampler.nvml.is_none());
            assert!(metrics.power_mw.is_none() && metrics.vram_percent.is_none());
        }
        let (status, _) = sampler.sample_device(
            Some(Device {
                id: String::new(),
                monitor: true,
                power: PowerDeviceD3,
            }),
            SampleRequest {
                metrics: true,
                power: false,
                processes: false,
            },
        );
        assert!(status.is_none());
    }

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
        let mut sampler = Sampler::default();
        let (_, metrics) = sampler.sample(SampleRequest {
            metrics: true,
            power: true,
            processes: true,
        });
        if device.power == PowerDeviceD3 {
            assert!(sampler.nvapi.is_none() && sampler.nvml.is_none());
            assert_eq!(device_power(&device.id).ok(), Some(PowerDeviceD3));
            assert_eq!(metrics.power_mw, None);
            assert_eq!(metrics.vram_percent, None);
        }
        println!("Power state {}: {metrics:?}", device.power);
        if let Some(Some(ml)) = &sampler.nvml
            && device_power(&device.id).ok() == Some(PowerDeviceD0)
            && let Some(gpu) = ml.single_gpu()
        {
            let mut fallback = GpuReadings::default();
            fallback.complete(None, Some(&gpu), || None);
            println!("NVML alone: {fallback:?}");
        }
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
