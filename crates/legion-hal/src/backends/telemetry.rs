use legion_common::{DiscreteGpu, Telemetry};
use windows_sys::Win32::{
    Foundation::FILETIME,
    System::{
        Performance::{
            PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
            PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
            PdhGetFormattedCounterValue, PdhOpenQueryW,
        },
        Power::{CallNtPowerInformation, PROCESSOR_POWER_INFORMATION, ProcessorInformation},
        SystemInformation::{GetSystemFirmwareTable, GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetSystemTimes},
    },
};

use super::{gpu, power::power_status};

pub struct SystemTelemetry {
    previous_cpu: Option<(u64, u64)>,
    gpu: gpu::Sampler,
    processor_info: Vec<PROCESSOR_POWER_INFORMATION>,
    processor_performance: Option<ProcessorPerformance>,
    memory_mhz: Option<u32>,
}

impl SystemTelemetry {
    pub fn open() -> Self {
        Self {
            previous_cpu: cpu_times(),
            gpu: gpu::Sampler::default(),
            // The size is fixed for ordinary laptop topologies. A failed query leaves the reading absent.
            processor_info: vec![
                PROCESSOR_POWER_INFORMATION::default();
                unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) } as usize
            ],
            processor_performance: ProcessorPerformance::open(),
            memory_mhz: smbios_memory_mhz(),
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
            let (discrete, gpu) = self.gpu.sample();
            (Some(discrete), gpu)
        } else {
            self.gpu = gpu::Sampler::default();
            (None, Default::default())
        };
        let (memory_percent, memory_used_mb, memory_total_mb) = memory_usage();
        let battery_percent = power_status()
            .ok()
            .map(|power| power.BatteryLifePercent)
            .filter(|&percent| percent <= 100);
        let processor_performance = self
            .processor_performance
            .as_mut()
            .and_then(ProcessorPerformance::sample);
        (
            Telemetry {
                cpu_percent,
                cpu_mhz: processor_speed(&mut self.processor_info, processor_performance),
                gpu_celsius: gpu.celsius,
                gpu_percent: gpu.percent,
                gpu_mhz: gpu.mhz,
                gpu_power_mw: gpu.power_mw,
                gpu_vram_percent: gpu.vram_percent,
                gpu_vram_used_mb: gpu.vram_used_mb,
                gpu_vram_total_mb: gpu.vram_total_mb,
                memory_percent,
                memory_used_mb,
                memory_total_mb,
                memory_mhz: self.memory_mhz,
                battery_percent,
                ..Telemetry::default()
            },
            discrete,
        )
    }
}

fn memory_usage() -> (Option<u8>, Option<u32>, Option<u32>) {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // dwLength matches the initialized MEMORYSTATUSEX struct size.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 || status.ullTotalPhys == 0 {
        return (None, None, None);
    }
    let total_mb = u32::try_from(status.ullTotalPhys / (1024 * 1024)).ok();
    let used_bytes = status.ullTotalPhys.saturating_sub(status.ullAvailPhys);
    let used_mb = u32::try_from(used_bytes / (1024 * 1024)).ok();
    let percent = u8::try_from(status.dwMemoryLoad.min(100)).ok();
    (percent, used_mb, total_mb)
}

fn smbios_memory_mhz() -> Option<u32> {
    const RSMB: u32 = u32::from_be_bytes(*b"RSMB");
    // First call with null buffer queries the required byte length.
    let size = unsafe { GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0) };
    if size <= 8 || size > 4 * 1024 * 1024 {
        return None;
    }
    let mut raw = vec![0u8; size as usize];
    let written = unsafe { GetSystemFirmwareTable(RSMB, 0, raw.as_mut_ptr().cast(), size) };
    if written <= 8 || written > size {
        return None;
    }
    parse_smbios_memory_mhz(&raw[..written as usize])
}

fn parse_smbios_memory_mhz(raw: &[u8]) -> Option<u32> {
    if raw.len() < 8 {
        return None;
    }
    let table_len = u32::from_le_bytes(raw[4..8].try_into().ok()?) as usize;
    let table = raw.get(8..8usize.checked_add(table_len)?.min(raw.len()))?;
    let mut pos = 0usize;
    let mut best: Option<u32> = None;
    while pos + 4 <= table.len() {
        let kind = table[pos];
        let len = usize::from(table[pos + 1]);
        if len < 4 || pos + len > table.len() {
            break;
        }
        if kind == 127 {
            break;
        }
        if kind == 17 && len >= 0x17 {
            let entry = &table[pos..pos + len];
            let size = u16::from_le_bytes([entry[0x0C], entry[0x0D]]);
            if size != 0 {
                let speed = read_smbios_speed(entry, 0x20, 0x58)
                    .or_else(|| read_smbios_speed(entry, 0x15, 0x54));
                if let Some(mhz) = speed.filter(|&v| (200..=20_000).contains(&v)) {
                    best = Some(best.map_or(mhz, |current| current.min(mhz)));
                }
            }
        }
        // Advance past the formatted section and double-NUL terminated string table.
        let mut cursor = pos + len;
        while cursor + 1 < table.len() && !(table[cursor] == 0 && table[cursor + 1] == 0) {
            cursor += 1;
        }
        if cursor + 2 > table.len() {
            break;
        }
        pos = cursor + 2;
    }
    best
}

fn read_smbios_speed(entry: &[u8], offset: usize, extended_offset: usize) -> Option<u32> {
    let raw = u16::from_le_bytes(entry.get(offset..offset + 2)?.try_into().ok()?);
    match raw {
        0 => None,
        0xFFFF => {
            let extended = u32::from_le_bytes(
                entry
                    .get(extended_offset..extended_offset + 4)?
                    .try_into()
                    .ok()?,
            );
            (extended > 0).then_some(extended)
        }
        value => Some(u32::from(value)),
    }
}

struct ProcessorPerformance {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

// PDH query handles are process-wide. The sampler owns the query exclusively and
// may move between the service's worker threads.
unsafe impl Send for ProcessorPerformance {}

impl ProcessorPerformance {
    fn open() -> Option<Self> {
        let mut query = std::ptr::null_mut();
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
            return None;
        }
        let mut source = Self {
            query,
            counter: std::ptr::null_mut(),
        };
        // The English API works regardless of the Windows display language.
        let status = unsafe {
            PdhAddEnglishCounterW(
                source.query,
                windows_sys::w!("\\Processor Information(_Total)\\% Processor Performance"),
                0,
                &mut source.counter,
            )
        };
        (status == 0).then_some(source)
    }

    fn sample(&mut self) -> Option<f64> {
        // This rate counter requires two collections, so the first sample may be absent.
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        // Defined in pdh.h but absent from windows-sys. Turbo can exceed 100%.
        const PDH_FMT_NOCAP100: u32 = 0x8000;
        let mut value = PDH_FMT_COUNTERVALUE::default();
        let status = unsafe {
            PdhGetFormattedCounterValue(
                self.counter,
                PDH_FMT_DOUBLE | PDH_FMT_NOCAP100,
                std::ptr::null_mut(),
                &mut value,
            )
        };
        if status != 0 || !matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA) {
            return None;
        }
        // PDH_FMT_DOUBLE selects this union member.
        Some(unsafe { value.Anonymous.doubleValue })
    }
}

impl Drop for ProcessorPerformance {
    fn drop(&mut self) {
        // Closing the query also releases its counter handle.
        unsafe { PdhCloseQuery(self.query) };
    }
}

fn processor_speed(
    buffer: &mut [PROCESSOR_POWER_INFORMATION],
    performance_percent: Option<f64>,
) -> Option<u32> {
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
    processor_speed_from_readings(buffer, performance_percent)
}

fn processor_speed_from_readings(
    processors: &[PROCESSOR_POWER_INFORMATION],
    performance_percent: Option<f64>,
) -> Option<u32> {
    // MaxMhz is the nominal clock used by the Windows power manager. CurrentMhz
    // can remain at that clock on CPUs with autonomous frequency control.
    let measured = performance_percent.and_then(|percent| {
        let nominal_mhz = average_mhz(processors.iter().map(|cpu| cpu.MaxMhz))?;
        let mhz = (f64::from(nominal_mhz) * percent / 100.0).round();
        (1.0..=f64::from(u32::MAX))
            .contains(&mhz)
            .then_some(mhz as u32)
    });
    // Retain the OS-reported frequency if PDH is unavailable or warming up.
    measured.or_else(|| average_mhz(processors.iter().map(|cpu| cpu.CurrentMhz)))
}

fn average_mhz(values: impl Iterator<Item = u32>) -> Option<u32> {
    let (sum, count) = values
        .filter(|&mhz| mhz > 0)
        .map(u64::from)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processor_speed_includes_turbo_and_downclocking() {
        let processors = [PROCESSOR_POWER_INFORMATION {
            MaxMhz: 2500,
            CurrentMhz: 2500,
            ..Default::default()
        }];
        assert_eq!(
            processor_speed_from_readings(&processors, Some(193.0)),
            Some(4825)
        );
        assert_eq!(
            processor_speed_from_readings(&processors, Some(60.0)),
            Some(1500)
        );
    }

    #[test]
    fn processor_speed_falls_back_for_unavailable_performance_data() {
        let processors = [
            PROCESSOR_POWER_INFORMATION {
                MaxMhz: 2500,
                CurrentMhz: 2000,
                ..Default::default()
            },
            PROCESSOR_POWER_INFORMATION::default(),
        ];
        for performance in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f64::NAN),
            Some(f64::INFINITY),
        ] {
            assert_eq!(
                processor_speed_from_readings(&processors, performance),
                Some(2000)
            );
        }
        assert_eq!(processor_speed_from_readings(&[], Some(193.0)), None);
    }

    fn smbios_frame(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut table = Vec::new();
        for entry in entries {
            table.extend_from_slice(entry);
            table.extend_from_slice(&[0, 0]);
        }
        let mut raw = vec![0, 3, 4, 0];
        raw.extend_from_slice(&(table.len() as u32).to_le_bytes());
        raw.extend_from_slice(&table);
        raw
    }

    fn type17(size: u16, rated: u16, configured: u16) -> Vec<u8> {
        let mut entry = vec![0u8; 0x22];
        entry[0] = 17;
        entry[1] = 0x22;
        entry[0x0C..0x0E].copy_from_slice(&size.to_le_bytes());
        entry[0x15..0x17].copy_from_slice(&rated.to_le_bytes());
        entry[0x20..0x22].copy_from_slice(&configured.to_le_bytes());
        entry
    }

    #[test]
    fn parses_configured_memory_speed_and_skips_empty_slots() {
        let mut type0 = vec![0u8; 4];
        type0[0] = 0;
        type0[1] = 4;
        type0.extend_from_slice(b"LENOVO\0LPCN65WW");
        let raw = smbios_frame(&[
            type0,
            type17(0, 5600, 5600),
            type17(16384, 5600, 5200),
            type17(16384, 5600, 5200),
        ]);
        assert_eq!(parse_smbios_memory_mhz(&raw), Some(5200));

        let fallback = smbios_frame(&[type17(16384, 4800, 0)]);
        assert_eq!(parse_smbios_memory_mhz(&fallback), Some(4800));

        let empty = smbios_frame(&[type17(0, 5600, 5200)]);
        assert_eq!(parse_smbios_memory_mhz(&empty), None);
    }
}
