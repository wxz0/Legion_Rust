use legion_common::GpuProcess;
pub(super) mod oc;
use std::ffi::c_void;

use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
};

type Query = unsafe extern "C" fn(u32) -> *const c_void;
type StatusFn = unsafe extern "C" fn() -> i32;
pub(super) type Gpu = *mut c_void;
type QueryApps = unsafe extern "C" fn(Gpu, *mut ActiveApp, *mut u32) -> i32;
type Coproc = unsafe extern "C" fn(Gpu, *mut c_void) -> i32;
type DisplayIds = unsafe extern "C" fn(Gpu, *mut c_void, *mut u32, u32) -> i32;
const QUERY_ACTIVE_APPS: u32 = 0x65b1_c5f5;
const COPROC_INFO: u32 = 0x0191_85be;
const CONNECTED_DISPLAYS: u32 = 0x0078_dba2;
const MAX_APPS: usize = 128;

#[repr(C)]
#[derive(Clone, Copy)]
struct ActiveApp {
    version: u32,
    pid: u32,
    name: [u8; 256],
}

pub(super) enum PowerState {
    Awake,
    Idle,
    Asleep,
}
type Enumerate = unsafe extern "C" fn(*mut Gpu, *mut u32) -> i32;
type GetThermal = unsafe extern "C" fn(Gpu, u32, *mut ThermalSettings) -> i32;
type GetUtilization = unsafe extern "C" fn(Gpu, *mut Utilization) -> i32;
type GetClocks = unsafe extern "C" fn(Gpu, *mut Clocks) -> i32;
type GetPower = unsafe extern "C" fn(Gpu, *mut PowerTopology) -> i32;
type GetMemory = unsafe extern "C" fn(Gpu, *mut MemoryInfo) -> i32;
type GetMemoryEx = unsafe extern "C" fn(Gpu, *mut MemoryInfoEx) -> i32;

const GPU_LIMIT: usize = 64;
const SENSOR_LIMIT: usize = 3;
const INITIALIZE: u32 = 0x0150_e828;
const UNLOAD: u32 = 0xd22b_dd7e;
const ENUM_PHYSICAL_GPUS: u32 = 0xe5ac_921f;
const GET_THERMAL_SETTINGS: u32 = 0xe364_0a56;
const GET_DYNAMIC_PSTATES: u32 = 0x60de_d2ed;
const GET_CLOCK_FREQUENCIES: u32 = 0xdcb6_16c3;
const GET_POWER_TOPOLOGY_STATUS: u32 = 0xedcf_624e;
const GET_MEMORY_INFO: u32 = 0x07f9_b368;
const GET_MEMORY_INFO_EX: u32 = 0xc059_9498;

#[repr(C)]
#[derive(Default)]
struct PowerTopology {
    version: u32,
    count: u32,
    entries: [PowerEntry; 4],
}

#[repr(C)]
#[derive(Default)]
struct PowerEntry {
    domain: u32,
    reserved: u32,
    power_mw: u32,
    reserved2: u32,
}

#[repr(C)]
#[derive(Default)]
struct MemoryInfo {
    version: u32,
    dedicated: u32,
    available: u32,
    system: u32,
    shared: u32,
    current_available: u32,
}

#[repr(C)]
#[derive(Default)]
struct MemoryInfoEx {
    version: u32,
    dedicated: u64,
    available: u64,
    system: u64,
    shared: u64,
    current_available: u64,
    eviction_size: u64,
    eviction_count: u64,
    promotion_size: u64,
    promotion_count: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Domain {
    flags: u32,
    value: u32,
}

#[repr(C)]
#[derive(Default)]
struct Utilization {
    version: u32,
    flags: u32,
    domains: [Domain; 8],
}

#[repr(C)]
#[derive(Default)]
struct Clocks {
    version: u32,
    clock_type: u32,
    domains: [Domain; 32],
}

#[derive(Default)]
pub struct GpuReadings {
    pub celsius: Option<i32>,
    pub percent: Option<u8>,
    pub mhz: Option<u32>,
    pub power_mw: Option<u32>,
    pub vram_percent: Option<u8>,
    pub vram_used_mb: Option<u32>,
    pub vram_total_mb: Option<u32>,
}

#[repr(C)]
#[derive(Default)]
struct ThermalSettings {
    version: u32,
    count: u32,
    sensor: [ThermalSensor; SENSOR_LIMIT],
}

#[repr(C)]
#[derive(Default)]
struct ThermalSensor {
    controller: i32,
    default_min_temp: i32,
    default_max_temp: i32,
    current_temp: i32,
    target: i32,
}

pub struct NvApi {
    query: Query,
    _library: SystemLibrary,
    unload: StatusFn,
    enumerate: Enumerate,
    get_thermal: Option<GetThermal>,
    get_utilization: Option<GetUtilization>,
    get_clocks: Option<GetClocks>,
    get_power: Option<GetPower>,
    get_memory: Option<GetMemory>,
    get_memory_ex: Option<GetMemoryEx>,
    query_apps: Option<QueryApps>,
    coproc: Option<Coproc>,
    display_ids: Option<DisplayIds>,
}

impl NvApi {
    pub fn open() -> Option<Self> {
        tracing::debug!("opening NVAPI for GPU telemetry");
        let filename = if cfg!(target_pointer_width = "64") {
            "nvapi64.dll"
        } else {
            "nvapi.dll"
        };
        let wide = filename.encode_utf16().chain([0]).collect::<Vec<_>>();
        // Load only the installed NVIDIA driver DLL from Windows' system directory.
        let library = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if library.is_null() {
            return None;
        }
        let library = SystemLibrary(library);
        // The export and interface IDs come from the NVIDIA NVAPI SDK.
        let symbol = unsafe { GetProcAddress(library.0, c"nvapi_QueryInterface".as_ptr().cast()) }?;
        let query: Query = unsafe { std::mem::transmute(symbol) };
        let initialize: StatusFn = unsafe { function(query, INITIALIZE)? };
        let unload = unsafe { function(query, UNLOAD)? };
        let enumerate = unsafe { function(query, ENUM_PHYSICAL_GPUS)? };
        let get_thermal = unsafe { function(query, GET_THERMAL_SETTINGS) };
        let get_utilization = unsafe { function(query, GET_DYNAMIC_PSTATES) };
        let get_clocks = unsafe { function(query, GET_CLOCK_FREQUENCIES) };
        if unsafe { initialize() } != 0 {
            return None;
        }
        Some(Self {
            query,
            _library: library,
            unload,
            enumerate,
            get_thermal,
            get_utilization,
            get_clocks,
            get_power: unsafe { function(query, GET_POWER_TOPOLOGY_STATUS) },
            get_memory: unsafe { function(query, GET_MEMORY_INFO) },
            get_memory_ex: unsafe { function(query, GET_MEMORY_INFO_EX) },
            query_apps: unsafe { function(query, QUERY_ACTIVE_APPS) },
            coproc: unsafe { function(query, COPROC_INFO) },
            display_ids: unsafe { function(query, CONNECTED_DISPLAYS) },
        })
    }

    pub(super) fn single_gpu(&self) -> Option<Gpu> {
        let mut handles = [std::ptr::null_mut(); GPU_LIMIT];
        let mut count = 0;
        // The array holds NVAPI_MAX_PHYSICAL_GPUS handles and count is writable.
        (unsafe { (self.enumerate)(handles.as_mut_ptr(), &mut count) } == 0
            && count == 1
            && !handles[0].is_null())
        .then_some(handles[0])
    }

    pub(super) fn power_state(&self, gpu: Gpu) -> Option<PowerState> {
        let read = self.coproc?;
        // The private NVAPI v7/v8 layouts use DWORD alignment, with the state byte at offset 0x24.
        for (version, size) in [(8, 108), (7, 96)] {
            let mut data = [0u32; 27];
            data[0] = (version << 16) | size;
            let status = unsafe { read(gpu, data.as_mut_ptr().cast()) };
            if status == 0 {
                return match data[9] & 0xff {
                    0 | 2 => Some(PowerState::Asleep),
                    1 if data[2] & ((1 << 29) | (1 << 1)) == ((1 << 29) | (1 << 1)) => {
                        Some(PowerState::Idle)
                    }
                    1 => Some(PowerState::Awake),
                    3 => Some(PowerState::Idle),
                    _ => None,
                };
            }
        }
        None
    }

    pub(super) fn connected_displays(&self, gpu: Gpu) -> Option<u32> {
        let function = self.display_ids?;
        let mut count = 0;
        // SDK's first call returns the required number without populating a buffer.
        (unsafe { function(gpu, std::ptr::null_mut(), &mut count, 0) } == 0).then_some(count)
    }

    pub(super) fn processes(&self, gpu: Gpu) -> Option<Vec<GpuProcess>> {
        let query = self.query_apps?;
        let mut buf = [ActiveApp {
            version: (2 << 16) | size_of::<ActiveApp>() as u32,
            pid: 0,
            name: [0; 256],
        }; MAX_APPS];
        let mut count = MAX_APPS as u32;
        if unsafe { query(gpu, buf.as_mut_ptr(), &mut count) } != 0 {
            return None;
        }
        let mut list = buf
            .get(..count as usize)?
            .iter()
            .filter(|app| app.pid != 0)
            .map(|app| {
                let end = app
                    .name
                    .iter()
                    .position(|b| *b == 0)
                    .unwrap_or(app.name.len());
                let name = String::from_utf8_lossy(&app.name[..end]);
                let name = name
                    .rsplit(['\\', '/'])
                    .next()
                    .filter(|name| !name.is_empty())
                    .unwrap_or("未知进程");
                GpuProcess {
                    pid: app.pid,
                    name: name
                        .chars()
                        .filter(|ch| !ch.is_control())
                        .take(96)
                        .collect(),
                }
            })
            .collect::<Vec<_>>();
        list.sort_unstable_by_key(|entry| entry.pid);
        list.dedup_by_key(|entry| entry.pid);
        // Limit this untrusted driver output so the complete IPC snapshot fits its frame budget.
        list.truncate(32);
        Some(list)
    }

    pub(super) fn readings(&self, gpu: Gpu) -> GpuReadings {
        GpuReadings {
            celsius: self.temperature(gpu),
            percent: self.utilization(gpu),
            mhz: self.clock(gpu),
            ..Default::default()
        }
    }

    pub(super) fn read_power_and_memory(&self, gpu: Gpu, readings: &mut GpuReadings) {
        readings.power_mw = self.power_mw(gpu);
        if let Some((percent, used, total)) = self.memory_ex(gpu).or_else(|| self.memory(gpu)) {
            readings.vram_percent = Some(percent);
            readings.vram_used_mb = Some(used);
            readings.vram_total_mb = Some(total);
        }
    }

    fn power_mw(&self, gpu: Gpu) -> Option<u32> {
        let read = self.get_power?;
        let mut output = PowerTopology {
            version: (1 << 16) | size_of::<PowerTopology>() as u32,
            ..Default::default()
        };
        if unsafe { read(gpu, &mut output) } != 0 {
            return None;
        }
        output
            .entries
            .get(..output.count as usize)?
            .iter()
            .filter(|entry| entry.power_mw <= 500_000)
            .max_by_key(|entry| (entry.domain == 0, entry.power_mw))
            .map(|entry| entry.power_mw)
    }

    fn memory_ex(&self, gpu: Gpu) -> Option<(u8, u32, u32)> {
        let read = self.get_memory_ex?;
        let mut output = MemoryInfoEx {
            version: (1 << 16) | size_of::<MemoryInfoEx>() as u32,
            ..Default::default()
        };
        if unsafe { read(gpu, &mut output) } != 0 {
            return None;
        }
        vram(output.dedicated, output.current_available)
    }

    fn memory(&self, gpu: Gpu) -> Option<(u8, u32, u32)> {
        let read = self.get_memory?;
        let mut output = MemoryInfo {
            version: (2 << 16) | size_of::<MemoryInfo>() as u32,
            ..Default::default()
        };
        if unsafe { read(gpu, &mut output) } != 0 {
            return None;
        }
        vram(
            u64::from(output.dedicated) * 1024,
            u64::from(output.current_available) * 1024,
        )
    }

    fn temperature(&self, gpu: Gpu) -> Option<i32> {
        let read = self.get_thermal?;
        let mut output = ThermalSettings {
            version: (2 << 16) | size_of::<ThermalSettings>() as u32,
            ..Default::default()
        };
        // Version two of the thermal structure holds up to three sensors.
        if unsafe { read(gpu, 15, &mut output) } != 0 {
            return None;
        }
        output
            .sensor
            .get(..output.count as usize)?
            .iter()
            .filter(|sensor| sensor.target == 1 && (-30..=150).contains(&sensor.current_temp))
            .map(|sensor| sensor.current_temp)
            .max()
    }

    fn utilization(&self, gpu: Gpu) -> Option<u8> {
        let read = self.get_utilization?;
        let mut output = Utilization {
            version: (1 << 16) | size_of::<Utilization>() as u32,
            ..Default::default()
        };
        // NVAPI's utilization domain 0 is the graphics engine.
        (unsafe { read(gpu, &mut output) } == 0
            && output.domains[0].flags & 1 != 0
            && output.domains[0].value <= 100)
            .then_some(output.domains[0].value as u8)
    }

    fn clock(&self, gpu: Gpu) -> Option<u32> {
        let read = self.get_clocks?;
        let mut output = Clocks {
            version: (3 << 16) | size_of::<Clocks>() as u32,
            ..Default::default()
        };
        // Clock type zero requests current clocks. Domain zero is the graphics clock in kHz.
        (unsafe { read(gpu, &mut output) } == 0
            && output.domains[0].flags & 1 != 0
            && output.domains[0].value > 0)
            .then(|| output.domains[0].value / 1000)
    }
}

fn vram(total_bytes: u64, free_bytes: u64) -> Option<(u8, u32, u32)> {
    const MIB: u64 = 1024 * 1024;
    let total_mb = u32::try_from(total_bytes / MIB).ok()?;
    if total_mb == 0 {
        return None;
    }
    let used_bytes = total_bytes.saturating_sub(free_bytes);
    let percent = (used_bytes * 100 / total_bytes) as u8;
    Some((percent, (used_bytes / MIB) as u32, total_mb))
}

impl Drop for NvApi {
    fn drop(&mut self) {
        // A successfully constructed instance owns a matching initialization reference.
        unsafe { (self.unload)() };
    }
}

// Each caller pairs an SDK interface ID with its corresponding C function type.
unsafe fn function<T: Copy>(query: Query, id: u32) -> Option<T> {
    let address = unsafe { query(id) };
    assert_eq!(size_of::<T>(), size_of::<*const c_void>());
    (!address.is_null()).then(|| unsafe { std::mem::transmute_copy(&address) })
}

struct SystemLibrary(HMODULE);

impl Drop for SystemLibrary {
    fn drop(&mut self) {
        // This handle owns one successful LoadLibraryExW reference.
        unsafe { FreeLibrary(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_vram_use_above_four_gib_and_handles_invalid_driver_values() {
        let gib = 1024 * 1024 * 1024;
        assert_eq!(vram(8 * gib, 3 * gib), Some((62, 5120, 8192)));
        assert_eq!(vram(8 * gib, 9 * gib), Some((0, 0, 8192)));
        assert_eq!(vram(0, 0), None);
    }
}
