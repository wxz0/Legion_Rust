use std::{
    collections::VecDeque,
    io,
    mem::offset_of,
    os::windows::io::{FromRawHandle, OwnedHandle},
    ptr::null,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    thread::{self, JoinHandle},
};

use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ALREADY_EXISTS, ERROR_SUCCESS, ERROR_WMI_INSTANCE_NOT_FOUND, GetLastError,
        },
        System::{
            Diagnostics::Etw::*,
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            Threading::{CreateMutexW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
        UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
    },
    core::{GUID, PCWSTR},
    w,
};

const SECOND: u64 = 1_000_000_000;
const IDLE: u64 = 1_500_000_000;
const CAPACITY: usize = 1024;
const SESSION: PCWSTR = w!("LegionRust.FpsMonitor");
const SESSION_GUID: GUID = GUID::from_u128(0x3b2307d1_ba96_4931_b346_c9ccd4d60183);
const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
const DXGK: GUID = GUID::from_u128(0x802ec45a_1e99_4b83_9920_87c98277ba9d);
const DXGI_PRESENT: u16 = 0x2a;
const DXGI_MULTIPLANE: u16 = 0x37;
const DXGK_PRESENT: u16 = 0xb8;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FpsReading {
    pub fps: Option<u32>,
    pub one_percent_low: Option<u32>,
}

#[derive(Default)]
pub struct FrameStats {
    pid: u32,
    timestamps: VecDeque<u64>,
}

impl FrameStats {
    pub fn record_present(&mut self, pid: u32, timestamp_ns: u64) {
        if self.pid != pid {
            self.pid = pid;
            self.timestamps.clear();
        }
        if self
            .timestamps
            .back()
            .is_some_and(|&last| last >= timestamp_ns)
        {
            return;
        }
        let floor = timestamp_ns.saturating_sub(5 * SECOND);
        while self.timestamps.len() >= CAPACITY
            || self.timestamps.front().is_some_and(|&ts| ts < floor)
        {
            self.timestamps.pop_front();
        }
        self.timestamps.push_back(timestamp_ns);
    }

    fn active(&self, now: u64) -> bool {
        self.timestamps
            .back()
            .is_some_and(|&last| now.saturating_sub(last) <= IDLE)
    }

    pub fn snapshot(&self, now_ns: u64) -> FpsReading {
        if !self.active(now_ns) {
            return FpsReading::default();
        }
        let start = self
            .timestamps
            .partition_point(|&ts| ts < now_ns.saturating_sub(SECOND));
        let mut recent = self.timestamps.iter().skip(start);
        let fps = recent.next().and_then(|first| {
            let intervals = recent.len();
            let span = self.timestamps.back()? - first;
            (intervals > 0).then(|| frames_per_second(intervals, span))
        });

        let start = self
            .timestamps
            .partition_point(|&ts| ts < now_ns.saturating_sub(3 * SECOND));
        let intervals = self.timestamps.len().saturating_sub(start + 1);
        let one_percent_low = (intervals >= 19).then(|| {
            let count = intervals.div_ceil(100);
            // At most eleven intervals can contribute. Keep only those, in ascending order.
            let mut slowest = [0; (CAPACITY - 1).div_ceil(100)];
            let slowest = &mut slowest[..count];
            let timestamps = self.timestamps.iter().skip(start);
            for (&first, &last) in timestamps.clone().zip(timestamps.skip(1)) {
                let interval = last - first;
                if interval > slowest[0] {
                    let end = slowest.partition_point(|&time| time < interval);
                    slowest.copy_within(1..end, 0);
                    slowest[end - 1] = interval;
                }
            }
            frames_per_second(count, slowest.iter().sum())
        });
        FpsReading {
            fps,
            one_percent_low,
        }
    }
}

fn frames_per_second(intervals: usize, span: u64) -> u32 {
    ((intervals as f64 * SECOND as f64) / span as f64).round() as u32
}

#[derive(Default)]
struct Sources {
    dxgi: FrameStats,
    kernel: FrameStats,
    foreground_since: u64,
}

struct Capture {
    pid: AtomicU32,
    data: Mutex<Sources>,
    frequency: u64,
}

pub struct FpsMonitor {
    worker: Option<JoinHandle<()>>,
    consumer: Option<PROCESSTRACE_HANDLE>,
    session: CONTROLTRACE_HANDLE,
    capture: Arc<Capture>,
    foreground: Option<u32>,
    _lease: OwnedHandle,
}

impl FpsMonitor {
    pub fn start() -> io::Result<Self> {
        let mutex = unsafe { CreateMutexW(null(), 0, w!("Global\\LegionRust.FpsMonitor")) };
        let last_error = unsafe { GetLastError() };
        if mutex.is_null() {
            return Err(io::Error::from_raw_os_error(last_error as i32));
        }
        let lease = unsafe { OwnedHandle::from_raw_handle(mutex) };
        if last_error == ERROR_ALREADY_EXISTS {
            return Err(io::Error::from_raw_os_error(last_error as i32));
        }

        let mut frequency = 0i64;
        if unsafe { QueryPerformanceFrequency(&mut frequency) } == 0 || frequency <= 0 {
            return Err(io::Error::other("no ETW performance-counter clock"));
        }
        let capture = Arc::new(Capture {
            pid: AtomicU32::new(0),
            data: Mutex::new(Sources::default()),
            frequency: frequency as u64,
        });
        let mut props = Properties::new();
        let mut session = CONTROLTRACE_HANDLE { Value: 0 };
        let existing = unsafe {
            ControlTraceW(
                session,
                SESSION,
                &mut props.trace,
                EVENT_TRACE_CONTROL_QUERY,
            )
        };
        if existing == ERROR_SUCCESS && same_guid(&props.trace.Wnode.Guid, &SESSION_GUID) {
            // The lease excludes other live Legion monitors, even in another Windows session.
            check(unsafe {
                ControlTraceW(session, SESSION, &mut props.trace, EVENT_TRACE_CONTROL_STOP)
            })?;
        }
        let mut props = Properties::new();
        check(unsafe { StartTraceW(&mut session, SESSION, &mut props.trace) })?;
        let mut monitor = Self {
            worker: None,
            consumer: None,
            session,
            capture,
            foreground: None,
            _lease: lease,
        };
        let dxgi = enable(session, &DXGI, 0x2, [DXGI_PRESENT, DXGI_MULTIPLANE]);
        let kernel = enable(session, &DXGK, 0x0800_0000, [DXGK_PRESENT]);
        dxgi.or(kernel)?;

        let capture = monitor.capture.clone();
        let mut log = EVENT_TRACE_LOGFILEW {
            LoggerName: SESSION.cast_mut(),
            Anonymous1: EVENT_TRACE_LOGFILEW_0 {
                ProcessTraceMode: PROCESS_TRACE_MODE_REAL_TIME
                    | PROCESS_TRACE_MODE_EVENT_RECORD
                    | PROCESS_TRACE_MODE_RAW_TIMESTAMP,
            },
            Anonymous2: EVENT_TRACE_LOGFILEW_1 {
                EventRecordCallback: Some(on_event),
            },
            Context: Arc::as_ptr(&capture).cast_mut().cast(),
            ..Default::default()
        };
        let consumer = unsafe { OpenTraceW(&mut log) };
        if consumer.Value == usize::MAX as u64 || consumer.Value == u64::MAX {
            return Err(io::Error::last_os_error());
        }
        monitor.consumer = Some(consumer);
        monitor.update_foreground();
        monitor.worker = Some(thread::Builder::new().name("legion-fps-etw".into()).spawn(
            move || {
                let status = unsafe { ProcessTrace(&consumer, 1, null(), null()) };
                tracing::debug!(status, "FPS trace stopped");
                drop(capture);
            },
        )?);
        Ok(monitor)
    }

    pub fn update_foreground(&mut self) {
        let foreground = super::processes::foreground_pid();
        if foreground == self.foreground {
            return;
        }
        self.foreground = foreground;
        let pid = foreground.filter(|&pid| render_candidate(pid)).unwrap_or(0);
        if let Ok(mut data) = self.capture.data.lock() {
            *data = Sources {
                foreground_since: current_ns(self.capture.frequency),
                ..Default::default()
            };
            self.capture.pid.store(pid, Ordering::Relaxed);
        }
    }

    pub fn is_running(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }

    pub fn snapshot(&self) -> FpsReading {
        let now = current_ns(self.capture.frequency);
        self.capture
            .data
            .lock()
            .map_or(FpsReading::default(), |data| {
                if data.dxgi.active(now) {
                    // DXGI and the kernel report the same presents for many games. Count one source.
                    data.dxgi.snapshot(now)
                } else {
                    data.kernel.snapshot(now)
                }
            })
    }
}

impl Drop for FpsMonitor {
    fn drop(&mut self) {
        self.capture.pid.store(0, Ordering::Relaxed);
        let mut props = Properties::new();
        let status = unsafe {
            ControlTraceW(
                self.session,
                null(),
                &mut props.trace,
                EVENT_TRACE_CONTROL_STOP,
            )
        };
        if !matches!(status, ERROR_SUCCESS | ERROR_WMI_INSTANCE_NOT_FOUND) {
            tracing::warn!(status, "could not stop the FPS trace session");
        }
        if let Some(consumer) = self.consumer.take() {
            unsafe { CloseTrace(consumer) };
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[repr(C)]
struct Properties {
    trace: EVENT_TRACE_PROPERTIES,
    name: [u16; 128],
}

impl Properties {
    fn new() -> Self {
        let mut trace = EVENT_TRACE_PROPERTIES::default();
        trace.Wnode.BufferSize = size_of::<Self>() as u32;
        trace.Wnode.Guid = SESSION_GUID;
        trace.Wnode.ClientContext = 1;
        trace.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        trace.BufferSize = 64;
        trace.MinimumBuffers = 4;
        trace.MaximumBuffers = 4;
        trace.FlushTimer = 1;
        trace.LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_NO_PER_PROCESSOR_BUFFERING;
        trace.LoggerNameOffset = offset_of!(Self, name) as u32;
        Self {
            trace,
            name: [0; 128],
        }
    }
}

fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

fn enable<const N: usize>(
    session: CONTROLTRACE_HANDLE,
    provider: &GUID,
    keyword: u64,
    ids: [u16; N],
) -> io::Result<()> {
    #[repr(C, align(8))]
    struct EventIds<const N: usize> {
        include: u8,
        reserved: u8,
        count: u16,
        ids: [u16; N],
    }
    let ids = EventIds {
        include: 1,
        reserved: 0,
        count: N as u16,
        ids,
    };
    let mut filter = EVENT_FILTER_DESCRIPTOR {
        Ptr: (&raw const ids) as u64,
        Size: (offset_of!(EventIds<N>, ids) + size_of_val(&ids.ids)) as u32,
        Type: EVENT_FILTER_TYPE_EVENT_ID,
    };
    let parameters = ENABLE_TRACE_PARAMETERS {
        Version: ENABLE_TRACE_PARAMETERS_VERSION_2,
        EnableFilterDesc: &mut filter,
        FilterDescCount: 1,
        ..Default::default()
    };
    check(unsafe {
        EnableTraceEx2(
            session,
            provider,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER,
            TRACE_LEVEL_INFORMATION as u8,
            keyword,
            0,
            0,
            &parameters,
        )
    })
}

fn same_guid(left: &GUID, right: &GUID) -> bool {
    left.data1 == right.data1
        && left.data2 == right.data2
        && left.data3 == right.data3
        && left.data4 == right.data4
}

fn current_ns(frequency: u64) -> u64 {
    let mut ticks = 0i64;
    unsafe { QueryPerformanceCounter(&mut ticks) };
    as_ns(ticks.max(0) as u64, frequency)
}

fn as_ns(ticks: u64, frequency: u64) -> u64 {
    (u128::from(ticks) * u128::from(SECOND) / u128::from(frequency)) as u64
}

fn render_candidate(pid: u32) -> bool {
    let mut shell_pid = 0;
    unsafe { GetWindowThreadProcessId(GetShellWindow(), &mut shell_pid) };
    if pid == shell_pid || pid == std::process::id() {
        return false;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    super::processes::query_image(&handle)
        .ok()
        .is_some_and(|path| {
            path.file_name().is_some_and(|name| {
                ![
                    "dwm.exe",
                    "explorer.exe",
                    "shellexperiencehost.exe",
                    "startmenuexperiencehost.exe",
                    "legionui.exe",
                ]
                .iter()
                .any(|system| name.eq_ignore_ascii_case(system))
            })
        })
}

unsafe extern "system" fn on_event(event: *mut EVENT_RECORD) {
    // ETW supplies an EVENT_RECORD and the context held by the monitor and worker.
    let event = unsafe { &*event };
    let capture = unsafe { &*event.UserContext.cast::<Capture>() };
    let header = &event.EventHeader;
    let pid = header.ProcessId;
    if pid == 0 || capture.pid.load(Ordering::Relaxed) != pid || header.TimeStamp < 0 {
        return;
    }
    let id = header.EventDescriptor.Id;
    let dxgi = same_guid(&header.ProviderId, &DXGI) && matches!(id, DXGI_PRESENT | DXGI_MULTIPLANE);
    let kernel = same_guid(&header.ProviderId, &DXGK) && id == DXGK_PRESENT;
    if !(dxgi || kernel) {
        return;
    }
    if dxgi {
        // In version zero, the first field is the swap-chain pointer, followed by Present flags.
        let flag_offset = if u32::from(header.Flags) & EVENT_HEADER_FLAG_32_BIT_HEADER != 0 {
            4
        } else {
            8
        };
        if header.EventDescriptor.Version != 0
            || event.UserDataLength < (flag_offset + 4) as u16
            || event.UserData.is_null()
        {
            return;
        }
        let flags = unsafe {
            event
                .UserData
                .cast::<u8>()
                .add(flag_offset)
                .cast::<u32>()
                .read_unaligned()
        };
        if flags & 1 != 0 {
            // DXGI_PRESENT_TEST does not submit a frame.
            return;
        }
    }
    if let Ok(mut data) = capture.data.lock() {
        let timestamp = as_ns(header.TimeStamp as u64, capture.frequency);
        if capture.pid.load(Ordering::Relaxed) == pid && timestamp >= data.foreground_since {
            let stats = if dxgi {
                &mut data.dxgi
            } else {
                &mut data.kernel
            };
            stats.record_present(pid, timestamp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_common_frame_rates_and_resets_for_another_pid() {
        for fps in [60, 144, 240] {
            let mut stats = FrameStats::default();
            for frame in 0..(fps * 6) {
                stats.record_present(71, frame * SECOND / fps);
            }
            let now = 6 * SECOND;
            let expected = Some(fps as u32);
            assert_eq!(
                stats.snapshot(now),
                FpsReading {
                    fps: expected,
                    one_percent_low: expected
                }
            );
            assert!(stats.timestamps.len() <= CAPACITY);
            assert_eq!(stats.snapshot(now + IDLE), FpsReading::default());
            stats.record_present(72, now);
            assert_eq!(stats.snapshot(now), FpsReading::default());
        }
    }

    #[test]
    fn uses_the_slowest_one_percent_and_requires_twenty_samples() {
        let mut stats = FrameStats::default();
        for frame in 0..19 {
            stats.record_present(7, frame * 10_000_000);
        }
        assert_eq!(
            stats.snapshot(180_000_000),
            FpsReading {
                fps: Some(100),
                one_percent_low: None
            }
        );
        stats.record_present(7, 280_000_000);
        assert_eq!(stats.snapshot(280_000_000).one_percent_low, Some(10));
        stats.record_present(7, 280_000_000);
        assert_eq!(stats.timestamps.len(), 20);
    }

    #[test]
    fn bounded_slowest_intervals_match_sorting_the_full_window() {
        for scale in [1, 5] {
            let mut stats = FrameStats::default();
            let mut time = SECOND;
            for frame in 0..(2 * CAPACITY) {
                time += ([1, 3, 2, 6, 2, 1, 2, 1, 2][frame % 9] * scale) * 1_000_000;
                stats.record_present(7, time);

                if frame % 97 != 19 && frame != CAPACITY - 1 {
                    continue;
                }
                for now in [time, time + 300_000_000] {
                    let recent: Vec<_> = stats
                        .timestamps
                        .iter()
                        .copied()
                        .filter(|&ts| ts >= now.saturating_sub(3 * SECOND))
                        .collect();
                    let mut intervals: Vec<_> =
                        recent.windows(2).map(|pair| pair[1] - pair[0]).collect();
                    let expected = (intervals.len() >= 19).then(|| {
                        let count = intervals.len().div_ceil(100);
                        intervals.sort_unstable_by(|left, right| right.cmp(left));
                        frames_per_second(count, intervals[..count].iter().sum())
                    });
                    assert_eq!(
                        stats.snapshot(now).one_percent_low,
                        expected,
                        "frame {frame}, scale {scale}"
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "requires an elevated Windows terminal and a foreground game"]
    fn native_fps_monitor_smoke() {
        let mut monitor = FpsMonitor::start().expect("start an elevated ETW session");
        let mut saw_frames = false;
        for _ in 0..10 {
            thread::sleep(std::time::Duration::from_millis(500));
            monitor.update_foreground();
            let reading = monitor.snapshot();
            println!("{reading:?}");
            saw_frames |= reading.fps.is_some();
        }
        drop(monitor);
        let mut props = Properties::new();
        let status = unsafe {
            ControlTraceW(
                CONTROLTRACE_HANDLE { Value: 0 },
                SESSION,
                &mut props.trace,
                EVENT_TRACE_CONTROL_QUERY,
            )
        };
        assert_eq!(status, ERROR_WMI_INSTANCE_NOT_FOUND);
        assert!(
            saw_frames,
            "keep a DXGI game in the foreground during this test"
        );
    }
}
