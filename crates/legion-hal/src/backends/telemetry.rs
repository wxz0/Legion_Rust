use legion_common::{DiscreteGpu, Telemetry};
use windows_sys::Win32::{
    Foundation::FILETIME,
    System::{
        Power::{CallNtPowerInformation, PROCESSOR_POWER_INFORMATION, ProcessorInformation},
        Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetSystemTimes},
    },
};

use super::{gpu, nvapi::NvApi, power::power_status};

pub struct SystemTelemetry {
    previous_cpu: Option<(u64, u64)>,
    gpu: Option<Option<NvApi>>,
    processor_info: Vec<PROCESSOR_POWER_INFORMATION>,
}

impl SystemTelemetry {
    pub fn open() -> Self {
        Self {
            previous_cpu: cpu_times(),
            gpu: None,
            // The size is fixed for ordinary laptop topologies. A failed query leaves the reading absent.
            processor_info: vec![
                PROCESSOR_POWER_INFORMATION::default();
                unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) } as usize
            ],
        }
    }

    pub fn sample(&mut self, poll_gpu: bool) -> (Telemetry, Option<DiscreteGpu>) {
        let cpu_percent = cpu_times().and_then(|current| {
            let previous = self.previous_cpu.replace(current)?;
            let idle = current.0.checked_sub(previous.0)?;
            let total = current.1.checked_sub(previous.1)?;
            let busy = total.checked_sub(idle)?;
            Some((busy.saturating_mul(100).checked_div(total)?) as u8)
        });
        let (discrete, gpu) = if poll_gpu {
            let (discrete, gpu) = gpu::sample(&mut self.gpu);
            (Some(discrete), gpu)
        } else {
            self.gpu = None;
            (None, Default::default())
        };
        let battery_percent = power_status()
            .ok()
            .map(|power| power.BatteryLifePercent)
            .filter(|&percent| percent <= 100);
        (
            Telemetry {
                cpu_percent,
                cpu_mhz: processor_speed(&mut self.processor_info),
                gpu_celsius: gpu.celsius,
                gpu_percent: gpu.percent,
                gpu_mhz: gpu.mhz,
                battery_percent,
                ..Telemetry::default()
            },
            discrete,
        )
    }
}

fn processor_speed(buffer: &mut [PROCESSOR_POWER_INFORMATION]) -> Option<u32> {
    if buffer.is_empty() {
        return None;
    }
    // ProcessorInformation writes one record per logical processor to this reusable buffer.
    let status = unsafe {
        CallNtPowerInformation(
            ProcessorInformation,
            std::ptr::null(),
            0,
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(buffer) as u32,
        )
    };
    if status != 0 {
        return None;
    }
    let (sum, count) = buffer
        .iter()
        .filter_map(|cpu| (cpu.CurrentMhz > 0).then_some(u64::from(cpu.CurrentMhz)))
        .fold((0, 0), |(sum, count), mhz| (sum + mhz, count + 1));
    sum.checked_div(count).map(|mhz| mhz as u32)
}

fn cpu_times() -> Option<(u64, u64)> {
    let (mut idle, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // Each pointer refers to a writable FILETIME. Kernel time includes idle time.
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    let ticks =
        |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    Some((ticks(idle), ticks(kernel).checked_add(ticks(user))?))
}
