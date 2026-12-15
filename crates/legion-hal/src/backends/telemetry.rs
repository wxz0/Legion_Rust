use legion_common::Telemetry;
use windows_sys::Win32::{Foundation::FILETIME, System::Threading::GetSystemTimes};

use super::{nvapi::NvApi, power::power_status};

pub struct SystemTelemetry {
    previous_cpu: Option<(u64, u64)>,
    gpu: Option<Option<NvApi>>,
}

impl SystemTelemetry {
    pub fn open() -> Self {
        Self {
            previous_cpu: cpu_times(),
            gpu: None,
        }
    }

    pub fn sample(&mut self, poll_gpu: bool) -> Telemetry {
        let cpu_percent = cpu_times().and_then(|current| {
            let previous = self.previous_cpu.replace(current)?;
            let idle = current.0.checked_sub(previous.0)?;
            let total = current.1.checked_sub(previous.1)?;
            let busy = total.checked_sub(idle)?;
            Some((busy.saturating_mul(100).checked_div(total)?) as u8)
        });
        let gpu_celsius = if poll_gpu {
            self.gpu
                .get_or_insert_with(NvApi::open)
                .as_ref()
                .and_then(NvApi::temperature)
        } else {
            self.gpu = None;
            None
        };
        let battery_percent = power_status()
            .ok()
            .map(|power| power.BatteryLifePercent)
            .filter(|&percent| percent <= 100);
        Telemetry {
            cpu_percent,
            gpu_celsius,
            battery_percent,
        }
    }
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
