use std::ffi::c_void;

use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
};

type Query = unsafe extern "C" fn(u32) -> *const c_void;
type StatusFn = unsafe extern "C" fn() -> i32;
type Gpu = *mut c_void;
type Enumerate = unsafe extern "C" fn(*mut Gpu, *mut u32) -> i32;
type GetThermal = unsafe extern "C" fn(Gpu, u32, *mut ThermalSettings) -> i32;
type GetUtilization = unsafe extern "C" fn(Gpu, *mut Utilization) -> i32;
type GetClocks = unsafe extern "C" fn(Gpu, *mut Clocks) -> i32;

const GPU_LIMIT: usize = 64;
const SENSOR_LIMIT: usize = 3;
const INITIALIZE: u32 = 0x0150_e828;
const UNLOAD: u32 = 0xd22b_dd7e;
const ENUM_PHYSICAL_GPUS: u32 = 0xe5ac_921f;
const GET_THERMAL_SETTINGS: u32 = 0xe364_0a56;
const GET_DYNAMIC_PSTATES: u32 = 0x60de_d2ed;
const GET_CLOCK_FREQUENCIES: u32 = 0xdcb6_16c3;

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
    _library: SystemLibrary,
    unload: StatusFn,
    enumerate: Enumerate,
    get_thermal: Option<GetThermal>,
    get_utilization: Option<GetUtilization>,
    get_clocks: Option<GetClocks>,
}

impl NvApi {
    pub fn open() -> Option<Self> {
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
            _library: library,
            unload,
            enumerate,
            get_thermal,
            get_utilization,
            get_clocks,
        })
    }

    pub fn readings(&self) -> GpuReadings {
        let mut handles = [std::ptr::null_mut(); GPU_LIMIT];
        let mut count = 0;
        // The array holds NVAPI_MAX_PHYSICAL_GPUS handles and count is writable.
        if unsafe { (self.enumerate)(handles.as_mut_ptr(), &mut count) } != 0 {
            return GpuReadings::default();
        }
        handles
            .get(..count as usize)
            .unwrap_or_default()
            .iter()
            .copied()
            .filter(|gpu| !gpu.is_null())
            .map(|gpu| GpuReadings {
                celsius: self.temperature(gpu),
                percent: self.utilization(gpu),
                mhz: self.clock(gpu),
            })
            // Keep temperature, utilization and clock from the same physical GPU.
            .max_by_key(|readings| (readings.celsius, readings.percent, readings.mhz))
            .unwrap_or_default()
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
