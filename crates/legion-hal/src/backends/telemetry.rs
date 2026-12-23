use std::ffi::c_void;

use legion_common::{DiscreteGpu, Telemetry};
use windows_sys::{
    Win32::{
        Foundation::{FILETIME, NTSTATUS},
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Power::{CallNtPowerInformation, PROCESSOR_POWER_INFORMATION, ProcessorInformation},
            SystemInformation::{GetSystemFirmwareTable, GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetSystemTimes},
        },
    },
    w,
};

use super::{gpu, power::power_status};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SampleRequest {
    pub cpu_freq: bool,
    pub gpu: gpu::SampleRequest,
}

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
            processor_performance: None,
            memory_mhz: smbios_memory_mhz(),
        }
    }

    pub fn sample(&mut self, request: SampleRequest) -> (Telemetry, Option<DiscreteGpu>) {
        let cpu_percent = cpu_times().and_then(|current| {
            let previous = self.previous_cpu.replace(current)?;
            let idle = current.0.checked_sub(previous.0)?;
            let total = current.1.checked_sub(previous.1)?;
            let busy = total.checked_sub(idle)?;
            Some((busy.saturating_mul(100).checked_div(total)?) as u8)
        });
        let (discrete, gpu) = self.gpu.sample(request.gpu);
        let (memory_percent, memory_used_mb, memory_total_mb) = memory_usage();
        let battery_percent = power_status()
            .ok()
            .map(|power| power.BatteryLifePercent)
            .filter(|&percent| percent <= 100);
        let cpu_mhz = if request.cpu_freq {
            processor_speed(&mut self.processor_info, |processors| {
                match self.processor_performance.as_mut() {
                    Some(source) => source.sample(processors),
                    None => {
                        self.processor_performance = ProcessorPerformance::open();
                        None
                    }
                }
            })
        } else {
            self.processor_performance = None;
            None
        };
        (
            Telemetry {
                cpu_percent,
                cpu_mhz,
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

type NtQuerySystemInformationFn =
    unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> NTSTATUS;

const SYSTEM_PROCESSOR_PERFORMANCE_DISTRIBUTION: u32 = 100;
const STATUS_INFO_LENGTH_MISMATCH: NTSTATUS = 0xC000_0004_u32 as NTSTATUS;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023_u32 as NTSTATUS;
const MAX_DISTRIBUTION_BYTES: usize = 4 * 1024 * 1024;

/// Reads real-time CPU boost/downclock percentage directly from the Windows kernel
/// (`SystemProcessorPerformanceDistribution`) without loading `pdh.dll` or depending
/// on Windows Performance Counter registry tables.
struct ProcessorPerformance {
    query: NtQuerySystemInformationFn,
    previous: Vec<u8>,
    current: Vec<u8>,
}

impl ProcessorPerformance {
    fn open() -> Option<Self> {
        let dll = unsafe { GetModuleHandleW(w!("ntdll.dll")) };
        if dll.is_null() {
            return None;
        }
        let symbol = unsafe { GetProcAddress(dll, c"NtQuerySystemInformation".as_ptr().cast()) }?;
        let query: NtQuerySystemInformationFn = unsafe { std::mem::transmute(symbol) };
        let mut previous = Vec::new();
        if !query_distribution(query, &mut previous) {
            return None;
        }
        Some(Self {
            query,
            previous,
            current: Vec::new(),
        })
    }

    fn sample(&mut self, processors: &[PROCESSOR_POWER_INFORMATION]) -> Option<u32> {
        if !query_distribution(self.query, &mut self.current) {
            return None;
        }
        let mhz = performance_mhz_from_snapshots(&self.previous, &self.current, processors);
        std::mem::swap(&mut self.previous, &mut self.current);
        mhz
    }
}

fn query_distribution(query: NtQuerySystemInformationFn, buffer: &mut Vec<u8>) -> bool {
    let mut needed = 0u32;
    for _ in 0..4 {
        let len = buffer.len() as u32;
        let ptr = if buffer.is_empty() {
            std::ptr::null_mut()
        } else {
            buffer.as_mut_ptr().cast()
        };
        let status = unsafe {
            query(
                SYSTEM_PROCESSOR_PERFORMANCE_DISTRIBUTION,
                ptr,
                len,
                &mut needed,
            )
        };
        if status >= 0 {
            let written = (needed as usize).min(buffer.len());
            buffer.truncate(written);
            return written >= 8;
        }
        if !matches!(
            status,
            STATUS_INFO_LENGTH_MISMATCH | STATUS_BUFFER_TOO_SMALL
        ) {
            return false;
        }
        let target = (needed as usize).max(buffer.len().saturating_mul(2).max(2048));
        if target == 0 || target > MAX_DISTRIBUTION_BYTES {
            return false;
        }
        buffer.resize(target, 0);
    }
    false
}

fn read_u32(slice: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        slice.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn read_u64(slice: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        slice.get(offset..offset + 8)?.try_into().ok()?,
    ))
}

fn performance_mhz_from_snapshots(
    prev: &[u8],
    curr: &[u8],
    processors: &[PROCESSOR_POWER_INFORMATION],
) -> Option<u32> {
    let count = read_u32(prev, 0)? as usize;
    if count == 0 || count != read_u32(curr, 0)? as usize {
        return None;
    }
    let table_end = 4usize.checked_add(count.checked_mul(4)?)?;
    if table_end > prev.len() || table_end > curr.len() {
        return None;
    }
    let mut total_hits: u128 = 0;
    let mut weighted_frequency: u128 = 0;
    for index in 0..count {
        let off_prev = read_u32(prev, 4 + index * 4)? as usize;
        let off_curr = read_u32(curr, 4 + index * 4)? as usize;
        let end_prev = if index + 1 < count {
            read_u32(prev, 4 + (index + 1) * 4)? as usize
        } else {
            prev.len()
        };
        let end_curr = if index + 1 < count {
            read_u32(curr, 4 + (index + 1) * 4)? as usize
        } else {
            curr.len()
        };
        let (Some(slice_prev), Some(slice_curr)) =
            (prev.get(off_prev..end_prev), curr.get(off_curr..end_curr))
        else {
            continue;
        };
        let (Some(num_prev), Some(states_prev)) =
            (read_u32(slice_prev, 0), read_u32(slice_prev, 4))
        else {
            continue;
        };
        let (Some(num_curr), Some(states_curr)) =
            (read_u32(slice_curr, 0), read_u32(slice_curr, 4))
        else {
            continue;
        };
        let state_count = states_curr as usize;
        if num_prev != num_curr || states_prev != states_curr || state_count == 0 {
            continue;
        }
        // Performance is relative to the nominal clock of this logical processor.
        let Some(cpu) = processors
            .get(num_curr as usize)
            .filter(|cpu| cpu.Number == num_curr)
            .or_else(|| processors.iter().find(|cpu| cpu.Number == num_curr))
            .filter(|cpu| cpu.MaxMhz != 0)
        else {
            continue;
        };
        let (Some(body_prev), Some(body_curr)) = (slice_prev.get(8..), slice_curr.get(8..)) else {
            continue;
        };
        // Windows 8.1/10/11 uses 16-byte HITCOUNT (u64 hits + u8 percent + padding);
        // Windows 8 used 8-byte HITCOUNT_WIN8 (u32 hits + u8 percent + padding).
        let stride = if state_count
            .checked_mul(16)
            .is_some_and(|need| body_prev.len() >= need && body_curr.len() >= need)
        {
            16usize
        } else if state_count
            .checked_mul(8)
            .is_some_and(|need| body_prev.len() >= need && body_curr.len() >= need)
        {
            8usize
        } else {
            continue;
        };
        let mut proc_hits: u128 = 0;
        let mut proc_weighted: u128 = 0;
        let mut valid = true;
        for state in 0..state_count {
            let base = state * stride;
            let (hits_prev, pct_prev, hits_curr, pct_curr) = if stride == 16 {
                let (Some(hp), Some(&pp), Some(hc), Some(&pc)) = (
                    read_u64(body_prev, base),
                    body_prev.get(base + 8),
                    read_u64(body_curr, base),
                    body_curr.get(base + 8),
                ) else {
                    valid = false;
                    break;
                };
                (hp, pp, hc, pc)
            } else {
                let (Some(hp), Some(&pp), Some(hc), Some(&pc)) = (
                    read_u32(body_prev, base).map(u64::from),
                    body_prev.get(base + 4),
                    read_u32(body_curr, base).map(u64::from),
                    body_curr.get(base + 4),
                ) else {
                    valid = false;
                    break;
                };
                (hp, pp, hc, pc)
            };
            if pct_prev != pct_curr || hits_curr < hits_prev {
                valid = false;
                break;
            }
            let delta = u128::from(hits_curr - hits_prev);
            proc_hits = proc_hits.saturating_add(delta);
            proc_weighted =
                proc_weighted.saturating_add(delta.saturating_mul(u128::from(pct_curr)));
        }
        if valid {
            total_hits = total_hits.saturating_add(proc_hits);
            weighted_frequency =
                weighted_frequency.saturating_add(proc_weighted * u128::from(cpu.MaxMhz));
        }
    }
    let mhz = (weighted_frequency as f64 / (total_hits as f64 * 100.0)).round();
    (1.0..=f64::from(u32::MAX))
        .contains(&mhz)
        .then_some(mhz as u32)
}

fn processor_speed(
    buffer: &mut [PROCESSOR_POWER_INFORMATION],
    measure: impl FnOnce(&[PROCESSOR_POWER_INFORMATION]) -> Option<u32>,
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
    // Keep the OS-reported clock when the native distribution is warming up or unavailable.
    measure(buffer).or_else(|| average_mhz(buffer.iter().map(|cpu| cpu.CurrentMhz)))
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
        for (percent, expected) in [(193, 4825), (60, 1500)] {
            let before = distribution_snapshot_16(&[(0, &[(0, percent)])]);
            let after = distribution_snapshot_16(&[(0, &[(100, percent)])]);
            assert_eq!(
                performance_mhz_from_snapshots(&before, &after, &processors),
                Some(expected)
            );
        }
    }

    #[test]
    fn unavailable_clock_values_do_not_affect_the_os_frequency_average() {
        assert_eq!(average_mhz([0, 1500, 2500].into_iter()), Some(2000));
        assert_eq!(average_mhz([0, 0].into_iter()), None);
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

    fn distribution_snapshot_16(processors: &[(u32, &[(u64, u8)])]) -> Vec<u8> {
        let header_len = (4 + processors.len() * 4).next_multiple_of(8);
        let mut buf = vec![0u8; header_len];
        buf[0..4].copy_from_slice(&(processors.len() as u32).to_le_bytes());
        for (index, &(proc_num, states)) in processors.iter().enumerate() {
            let offset = buf.len() as u32;
            buf[4 + index * 4..8 + index * 4].copy_from_slice(&offset.to_le_bytes());
            buf.extend_from_slice(&proc_num.to_le_bytes());
            buf.extend_from_slice(&(states.len() as u32).to_le_bytes());
            for &(hits, pct) in states {
                buf.extend_from_slice(&hits.to_le_bytes());
                buf.push(pct);
                buf.extend_from_slice(&[0u8; 7]);
            }
        }
        buf
    }

    #[test]
    fn computes_boost_percentage_from_kernel_performance_distribution() {
        // Two-bucket HWP/CPPC representation (0% and 255%) as reported by Windows 10/11.
        let before =
            distribution_snapshot_16(&[(0, &[(100, 0), (200, 255)]), (1, &[(50, 0), (150, 255)])]);
        let after = distribution_snapshot_16(&[
            (0, &[(300, 0), (1000, 255)]), // d0=200, d1=800 -> 800*255/1000 = 204%
            (1, &[(150, 0), (450, 255)]),  // d0=100, d1=300 -> 300*255/400 = 191.25%
        ]);
        let cores = [0, 1].map(|number| PROCESSOR_POWER_INFORMATION {
            Number: number,
            MaxMhz: 2501,
            CurrentMhz: 2501,
            ..Default::default()
        });
        assert_eq!(
            performance_mhz_from_snapshots(&before, &after, &cores),
            Some(5011)
        );
        assert_eq!(performance_mhz_from_snapshots(&after, &after, &cores), None);
    }

    #[test]
    fn uses_each_processors_nominal_frequency_before_weighting() {
        let before = distribution_snapshot_16(&[(0, &[(100, 100)]), (1, &[(100, 100)])]);
        let after = distribution_snapshot_16(&[(0, &[(190, 100)]), (1, &[(110, 100)])]);
        let cores = [
            PROCESSOR_POWER_INFORMATION {
                Number: 1,
                MaxMhz: 2000,
                ..Default::default()
            },
            PROCESSOR_POWER_INFORMATION {
                Number: 0,
                MaxMhz: 4000,
                ..Default::default()
            },
        ];
        assert_eq!(
            performance_mhz_from_snapshots(&before, &after, &cores),
            Some(3800)
        );
    }
}
