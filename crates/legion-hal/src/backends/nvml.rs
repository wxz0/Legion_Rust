//! Read-only NVML queries for a single, already awake NVIDIA adapter.
use super::{
    app_data,
    gpu::{SystemLibrary, vram},
};
use std::{ffi::c_void, ptr::null_mut};
use windows_sys::Win32::{System::LibraryLoader::GetProcAddress, UI::Shell::FOLDERID_ProgramFiles};

type Handle = *mut c_void;
type Status = unsafe extern "C" fn() -> i32;
type Count = unsafe extern "C" fn(*mut u32) -> i32;
type ByIndex = unsafe extern "C" fn(u32, *mut Handle) -> i32;
type Query<T> = unsafe extern "C" fn(Handle, *mut T) -> i32;
type DomainQuery = unsafe extern "C" fn(Handle, u32, *mut u32) -> i32;

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: u32,
    memory: u32,
}

// nvmlMemory_t matches the unversioned nvmlDeviceGetMemoryInfo export.
#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}

fn library() -> Option<SystemLibrary> {
    // DCH drivers install in System32. Standard drivers use the NVSMI directory.
    // Never search the current directory, user PATH or an environment override.
    SystemLibrary::load("nvml.dll").or_else(|| {
        let path = app_data::known_folder(&FOLDERID_ProgramFiles)
            .ok()?
            .join(r"NVIDIA Corporation\NVSMI\nvml.dll");
        SystemLibrary::load(path)
    })
}

pub(super) struct Nvml {
    _library: SystemLibrary,
    shutdown: Status,
    count: Count,
    by_index: ByIndex,
    queries: Queries,
}

#[derive(Default)]
struct Queries {
    power: Option<Query<u32>>,
    temperature: Option<DomainQuery>,
    utilization: Option<Query<Utilization>>,
    clock: Option<DomainQuery>,
    memory: Option<Query<Memory>>,
}

impl Nvml {
    pub fn open() -> Option<Self> {
        let library = library()?;
        // Each C export is paired with its nvml.h signature. The library lives
        // until after shutdown. Missing metric exports only disable that metric.
        macro_rules! load {
            ($name:expr, $ty:ty) => {
                unsafe {
                    GetProcAddress(library.0, $name.as_ptr().cast())
                        .map(|address| std::mem::transmute::<_, $ty>(address))
                }
            };
        }
        let init = load!(c"nvmlInit_v2", Status)?;
        let shutdown = load!(c"nvmlShutdown", Status)?;
        let count = load!(c"nvmlDeviceGetCount_v2", Count)?;
        let by_index = load!(c"nvmlDeviceGetHandleByIndex_v2", ByIndex)?;
        if unsafe { init() } != 0 {
            return None;
        }
        Some(Self {
            shutdown,
            count,
            by_index,
            queries: Queries {
                power: load!(c"nvmlDeviceGetPowerUsage", Query<u32>),
                temperature: load!(c"nvmlDeviceGetTemperature", DomainQuery),
                utilization: load!(c"nvmlDeviceGetUtilizationRates", Query<Utilization>),
                clock: load!(c"nvmlDeviceGetClockInfo", DomainQuery),
                memory: load!(c"nvmlDeviceGetMemoryInfo", Query<Memory>),
            },
            _library: library,
        })
    }

    pub fn single_gpu(&self) -> Option<Device<'_>> {
        let mut count = 0;
        let mut handle = null_mut();
        // Reacquire after each PnP check instead of retaining a handle across sleep.
        (unsafe { (self.count)(&mut count) } == 0
            && count == 1
            && unsafe { (self.by_index)(0, &mut handle) } == 0
            && !handle.is_null())
        .then_some(Device {
            api: &self.queries,
            handle,
        })
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        // Each successful nvmlInit_v2 owns exactly one reference.
        unsafe { (self.shutdown)() };
    }
}

pub(super) struct Device<'a> {
    api: &'a Queries,
    handle: Handle,
}

impl Device<'_> {
    fn query<T: Default>(&self, read: Option<Query<T>>) -> Option<T> {
        let mut value = T::default();
        (unsafe { read?(self.handle, &mut value) } == 0).then_some(value)
    }

    fn domain(&self, read: Option<DomainQuery>, domain: u32) -> Option<u32> {
        let mut value = 0;
        (unsafe { read?(self.handle, domain, &mut value) } == 0).then_some(value)
    }

    pub fn power_mw(&self) -> Option<u32> {
        self.query(self.api.power).filter(|mw| *mw <= 500_000)
    }

    pub fn temperature(&self) -> Option<i32> {
        const TEMPERATURE_GPU: u32 = 0;
        let celsius = self.domain(self.api.temperature, TEMPERATURE_GPU)?;
        (celsius <= 150).then_some(celsius as i32)
    }

    pub fn utilization(&self) -> Option<u8> {
        let percent = self.query(self.api.utilization)?.gpu;
        (percent <= 100).then_some(percent as u8)
    }

    pub fn clock(&self) -> Option<u32> {
        const CLOCK_GRAPHICS: u32 = 0;
        self.domain(self.api.clock, CLOCK_GRAPHICS)
            .filter(|mhz| *mhz > 0 && *mhz != u32::MAX)
    }

    pub fn memory(&self) -> Option<(u8, u32, u32)> {
        let memory = self.query(self.api.memory)?;
        vram(memory.total, memory.used)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::gpu::GpuReadings;

    unsafe extern "C" fn power(_: Handle, value: *mut u32) -> i32 {
        unsafe { *value = 14_130 };
        0
    }
    unsafe extern "C" fn failed(_: Handle, _: *mut u32) -> i32 {
        3
    }
    unsafe extern "C" fn sensor(_: Handle, domain: u32, value: *mut u32) -> i32 {
        unsafe { *value = 48 };
        domain as i32
    }
    unsafe extern "C" fn utilization(_: Handle, value: *mut Utilization) -> i32 {
        unsafe { (*value).gpu = 17 };
        0
    }
    unsafe extern "C" fn memory(_: Handle, value: *mut Memory) -> i32 {
        unsafe {
            (*value).total = 8 << 30;
            (*value).used = 2 << 30;
        }
        0
    }

    #[test]
    fn nvml_power_wins_and_only_missing_nvapi_metrics_are_filled() {
        let api = Queries {
            power: Some(power),
            temperature: Some(sensor),
            utilization: Some(utilization),
            clock: Some(sensor),
            memory: Some(memory),
        };
        let ml = Device {
            api: &api,
            handle: null_mut(),
        };
        let mut mixed = GpuReadings {
            percent: Some(0),
            mhz: Some(1890),
            ..Default::default()
        };
        mixed.complete(Some((50, 2048, 4096)), Some(&ml), || {
            panic!("redundant NVAPI power query")
        });
        assert_eq!(mixed.power_mw, Some(14_130));
        assert_eq!(
            (mixed.percent, mixed.mhz, mixed.celsius),
            (Some(0), Some(1890), Some(48))
        );
        assert_eq!(
            (mixed.vram_percent, mixed.vram_total_mb),
            (Some(50), Some(4096))
        );

        let mut fallback = GpuReadings::default();
        fallback.complete(None, Some(&ml), || None);
        assert_eq!((fallback.percent, fallback.mhz), (Some(17), Some(48)));
        assert_eq!(
            (
                fallback.vram_percent,
                fallback.vram_used_mb,
                fallback.vram_total_mb
            ),
            (Some(25), Some(2048), Some(8192))
        );
    }

    #[test]
    fn missing_library_export_or_failed_call_falls_back_without_fabricating_zero() {
        for power in [None, Some(failed as Query<u32>)] {
            let api = Queries {
                power,
                temperature: Some(sensor),
                ..Default::default()
            };
            let ml = Device {
                api: &api,
                handle: null_mut(),
            };
            let mut metrics = GpuReadings::default();
            metrics.complete(None, Some(&ml), || Some(24_000));
            assert_eq!(
                (metrics.power_mw, metrics.celsius),
                (Some(24_000), Some(48))
            );
            assert!(metrics.percent.is_none() && metrics.vram_percent.is_none());
        }
        let mut metrics = GpuReadings::default();
        metrics.complete(None, None, || Some(12_000));
        assert_eq!(metrics.power_mw, Some(12_000));
        metrics.complete(None, None, || None);
        assert_eq!(metrics.power_mw, None);
    }
}
