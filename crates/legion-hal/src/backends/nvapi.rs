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

const GPU_LIMIT: usize = 64;
const SENSOR_LIMIT: usize = 3;
const INITIALIZE: u32 = 0x0150_e828;
const UNLOAD: u32 = 0xd22b_dd7e;
const ENUM_PHYSICAL_GPUS: u32 = 0xe5ac_921f;
const GET_THERMAL_SETTINGS: u32 = 0xe364_0a56;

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
    get_thermal: GetThermal,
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
        let get_thermal = unsafe { function(query, GET_THERMAL_SETTINGS)? };
        if unsafe { initialize() } != 0 {
            return None;
        }
        Some(Self {
            _library: library,
            unload,
            enumerate,
            get_thermal,
        })
    }

    pub fn temperature(&self) -> Option<i32> {
        let mut handles = [std::ptr::null_mut(); GPU_LIMIT];
        let mut count = 0;
        // The array holds NVAPI_MAX_PHYSICAL_GPUS handles and count is writable.
        if unsafe { (self.enumerate)(handles.as_mut_ptr(), &mut count) } != 0 {
            return None;
        }
        handles
            .get(..count as usize)?
            .iter()
            .filter_map(|&gpu| {
                if gpu.is_null() {
                    return None;
                }
                let version = (2 << 16) | size_of::<ThermalSettings>() as u32;
                let mut output = ThermalSettings {
                    version,
                    ..Default::default()
                };
                // Version two of the thermal structure holds up to three sensors.
                if unsafe { (self.get_thermal)(gpu, 15, &mut output) } != 0 {
                    return None;
                }
                output
                    .sensor
                    .get(..output.count as usize)?
                    .iter()
                    .filter(|sensor| {
                        sensor.target == 1 && (-30..=150).contains(&sensor.current_temp)
                    })
                    .map(|sensor| sensor.current_temp)
                    .max()
            })
            .max()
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
