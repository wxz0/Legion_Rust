//! Optional memory housekeeping. Only explicitly scheduled cleanup calls this backend.
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::c_void,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::Mutex,
    time::{Duration, Instant},
};

use legion_common::game_scheduler::MemoryCleanupMode;
use windows_sys::{
    Win32::{
        Foundation::{ERROR_NO_TOKEN, ERROR_SUCCESS, FILETIME, GetLastError, LUID, NTSTATUS},
        Security::{
            AdjustTokenPrivileges, DuplicateTokenEx, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
            RevertToSelf, SE_PRIVILEGE_ENABLED, SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES,
            TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenImpersonation,
        },
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Memory::{GetProcessHeap, HeapCompact, SetProcessWorkingSetSizeEx},
            SystemInformation::{GetSystemTimeAsFileTime, GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{
                GetCurrentProcess, GetCurrentProcessId, GetCurrentThread, GetProcessTimes,
                IsProcessCritical, OpenProcess, OpenProcessToken, OpenThreadToken,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, SetThreadToken,
            },
        },
    },
    w,
};

use super::{
    game_store, interactive_user,
    processes::{ProcessEntry, foreground_pid, query_image, session_id, snapshot_entries},
};

const BUDGET: Duration = Duration::from_secs(3);
const COOLDOWN: Duration = Duration::from_secs(60);
const MIB: u64 = 1024 * 1024;
static CLEANUP: Mutex<Cooldown> = Mutex::new(Cooldown { last: None });

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CleanupSkip {
    Disabled,
    BelowThreshold,
    Cooldown,
    NoActiveGame,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MemoryCleanupReport {
    pub trimmed_processes: u32,
    pub standby_purged: bool,
    pub before_avail_mb: u32,
    pub after_avail_mb: u32,
    pub reclaimed_mb: u32,
    pub skipped: Option<CleanupSkip>,
    pub standby_error: Option<String>,
}

#[derive(Default)]
struct Cooldown {
    last: Option<Instant>,
}

impl Cooldown {
    fn acquire(&mut self, now: Instant) -> bool {
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < COOLDOWN)
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

/// Runs HeapCompact on the default process heap and returns its largest free block in bytes.
/// Leaves the working set resident for the performance overlay.
pub fn compact_current_process_heap() -> usize {
    // Safety: operates strictly on the calling process's default serialized heap.
    unsafe {
        let heap = GetProcessHeap();
        if heap.is_null() {
            0
        } else {
            HeapCompact(heap, 0)
        }
    }
}

/// Compacts the default process heap and asks Windows to trim the current
/// process's working set while idle. Self-only and best-effort; never touches
/// other processes or hardware state.
pub fn trim_current_process() -> bool {
    let _ = compact_current_process_heap();
    // Safety: operates strictly on the calling process's own working set.
    unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0) != 0 }
}

/// Runs on a blocking worker with an overall deadline. The worker checks the deadline
/// before every native write; a native call already in progress cannot be cancelled.
pub async fn clean_memory(
    mode: MemoryCleanupMode,
    min_percent: u8,
    protected_pids: &BTreeSet<u32>,
) -> io::Result<MemoryCleanupReport> {
    if min_percent > 100 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "memory threshold must be 0 to 100",
        ));
    }
    if mode == MemoryCleanupMode::Disabled {
        return Ok(MemoryCleanupReport {
            skipped: Some(CleanupSkip::Disabled),
            ..Default::default()
        });
    }
    if protected_pids.iter().all(|&pid| pid <= 4) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "memory cleanup requires an active game process",
        ));
    }
    let protected = protected_pids.clone();
    let deadline = Instant::now() + BUDGET;
    let worker = tokio::task::spawn_blocking(move || {
        cleanup_worker(mode, min_percent, &protected, deadline)
    });
    tokio::time::timeout(BUDGET, worker)
        .await
        .map_err(|_| timed_out())?
        .map_err(io::Error::other)?
}

/// Deterministic input and result; never queries or modifies the host.
pub fn mock_cleanup(mode: MemoryCleanupMode, min_percent: u8) -> MemoryCleanupReport {
    const MOCK_LOAD: u8 = 58;
    const AVAILABLE_MB: u32 = 13_762;
    let skipped = skip_reason(mode, min_percent, MOCK_LOAD);
    let standby_purged = skipped.is_none() && mode == MemoryCleanupMode::WorkingSetAndStandby;
    let reclaimed_mb = if skipped.is_some() {
        0
    } else if standby_purged {
        192
    } else {
        64
    };
    MemoryCleanupReport {
        trimmed_processes: if skipped.is_some() { 0 } else { 3 },
        standby_purged,
        before_avail_mb: AVAILABLE_MB,
        after_avail_mb: AVAILABLE_MB + reclaimed_mb,
        reclaimed_mb,
        skipped,
        standby_error: None,
    }
}

fn skip_reason(mode: MemoryCleanupMode, min_percent: u8, current: u8) -> Option<CleanupSkip> {
    if mode == MemoryCleanupMode::Disabled {
        Some(CleanupSkip::Disabled)
    } else if current < min_percent {
        Some(CleanupSkip::BelowThreshold)
    } else {
        None
    }
}

fn memory_status() -> io::Result<MEMORYSTATUSEX> {
    let mut snapshot = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut snapshot) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(snapshot)
}

fn cleanup_worker(
    mode: MemoryCleanupMode,
    min_percent: u8,
    protected: &BTreeSet<u32>,
    deadline: Instant,
) -> io::Result<MemoryCleanupReport> {
    let before = memory_status()?;
    let before_avail_mb = to_mb(before.ullAvailPhys);
    let mut report = MemoryCleanupReport {
        before_avail_mb,
        after_avail_mb: before_avail_mb,
        ..Default::default()
    };
    report.skipped = skip_reason(mode, min_percent, before.dwMemoryLoad.min(100) as u8);
    if report.skipped.is_some() {
        return Ok(report);
    }
    if Instant::now() >= deadline {
        return Err(timed_out());
    }
    // The cooldown is claimed before modifying anything, including failed or timed-out runs.
    if !CLEANUP.lock().unwrap().acquire(Instant::now()) {
        report.skipped = Some(CleanupSkip::Cooldown);
        return Ok(report);
    }
    let Some(trimmed) = interactive_user::as_user(|| trim_background(protected, deadline))?? else {
        report.skipped = Some(CleanupSkip::NoActiveGame);
        return Ok(report);
    };
    report.trimmed_processes = trimmed;
    if mode == MemoryCleanupMode::WorkingSetAndStandby && Instant::now() < deadline {
        match purge_standby(deadline) {
            Ok(()) => report.standby_purged = true,
            Err(error) => report.standby_error = Some(error.to_string()),
        }
    }
    report.after_avail_mb = to_mb(memory_status()?.ullAvailPhys);
    report.reclaimed_mb = report.after_avail_mb.saturating_sub(report.before_avail_mb);
    Ok(report)
}

fn to_mb(bytes: u64) -> u32 {
    (bytes / MIB).min(u64::from(u32::MAX)) as u32
}
fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "memory cleanup deadline reached")
}

fn protected_tree(entries: &[ProcessEntry], seeds: &BTreeSet<u32>) -> BTreeSet<u32> {
    let parents: BTreeMap<_, _> = entries
        .iter()
        .map(|entry| (entry.pid, entry.parent_pid))
        .collect();
    let mut result = BTreeSet::new();
    for seed in seeds {
        let mut current = *seed;
        while result.insert(current) {
            let Some(&parent) = parents.get(&current).filter(|&&parent| parent > 4) else {
                break;
            };
            current = parent;
        }
    }
    // Also leave game child processes alone (e.g. crash handlers and audio helpers),
    // without protecting unrelated siblings launched by the same Steam/Explorer process.
    let mut children = BTreeMap::<u32, Vec<u32>>::new();
    for entry in entries {
        children
            .entry(entry.parent_pid)
            .or_default()
            .push(entry.pid);
    }
    let mut visited = BTreeSet::new();
    let mut pending: Vec<_> = seeds.iter().copied().collect();
    while let Some(pid) = pending.pop() {
        if visited.insert(pid) {
            result.insert(pid);
            if let Some(children) = children.get(&pid) {
                pending.extend(children);
            }
        }
    }
    result
}

pub fn protected_executable(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "" | "system"
            | "registry"
            | "memory compression"
            | "smss.exe"
            | "csrss.exe"
            | "wininit.exe"
            | "services.exe"
            | "lsass.exe"
            | "svchost.exe"
            | "dwm.exe"
            | "fontdrvhost.exe"
            | "winlogon.exe"
            | "audiodg.exe"
            | "explorer.exe"
            | "sihost.exe"
            | "taskhostw.exe"
            | "legionagent.exe"
            | "legionui.exe"
            | "legioncli.exe"
            | "beservice.exe"
            | "beservice_x64.exe"
            | "vgc.exe"
            | "vgtray.exe"
            | "vgm.exe"
            | "pbagent.exe"
    ) || [
        "easyanticheat",
        "battleye",
        "ace-",
        "sguard",
        "faceit",
        "punkbuster",
        "pnkbstr",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

fn trim_background(game_pids: &BTreeSet<u32>, deadline: Instant) -> io::Result<Option<u32>> {
    let own = unsafe { GetCurrentProcessId() };
    let own_session = session_id(own).ok_or_else(io::Error::last_os_error)?;
    let own_sid = interactive_user::sid()?;
    let windows_dir = game_store::windows_directory()?;
    let mut snapshot_started = FILETIME::default();
    unsafe { GetSystemTimeAsFileTime(&mut snapshot_started) };
    let entries = snapshot_entries()?;
    if !entries.iter().any(|entry| {
        entry.pid > 4
            && entry.pid != own
            && game_pids.contains(&entry.pid)
            && session_id(entry.pid) == Some(own_session)
    }) {
        return Ok(None);
    }
    let mut seeds = game_pids.clone();
    if let Some(pid) = foreground_pid() {
        seeds.insert(pid);
    }
    let protected = protected_tree(&entries, &seeds);
    let mut count = 0;
    for entry in entries {
        if Instant::now() >= deadline {
            break;
        }
        if entry.pid <= 4
            || entry.pid == own
            || protected.contains(&entry.pid)
            || protected_executable(&entry.exe_name)
            || session_id(entry.pid) != Some(own_session)
        {
            continue;
        }
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA,
                0,
                entry.pid,
            )
        };
        if handle.is_null() {
            continue;
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut critical = 0;
        if unsafe { IsProcessCritical(handle.as_raw_handle(), &mut critical) } == 0 || critical != 0
        {
            continue;
        }
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        if unsafe {
            GetProcessTimes(
                handle.as_raw_handle(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        } == 0
            || filetime(snapshot_started).saturating_sub(filetime(created)) < 30 * 10_000_000
        {
            continue;
        }
        let Ok(image) = query_image(&handle) else {
            continue;
        };
        let Some(path) = game_store::eligible_path(&image.to_string_lossy(), &windows_dir) else {
            continue;
        };
        let actual = path.rsplit('\\').next().unwrap_or(&path);
        if actual != entry.exe_name
            || protected_executable(actual)
            || interactive_user::process_sid(handle.as_raw_handle())
                .ok()
                .as_deref()
                != Some(&own_sid)
        {
            continue;
        }
        if Instant::now() < deadline
            && foreground_pid() != Some(entry.pid)
            && unsafe {
                SetProcessWorkingSetSizeEx(handle.as_raw_handle(), usize::MAX, usize::MAX, 0)
            } != 0
        {
            count += 1;
        }
    }
    Ok(Some(count))
}

fn filetime(value: FILETIME) -> u64 {
    (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime)
}

fn purge_standby(deadline: Instant) -> io::Result<()> {
    // Only the explicitly selected advanced mode reaches this function. Use a private
    // impersonation token on this worker so no other Agent request gains the privilege.
    let token = standby_token()?;
    let dll = unsafe { GetModuleHandleW(w!("ntdll.dll")) };
    if dll.is_null() {
        return Err(io::Error::last_os_error());
    }
    let function = unsafe { GetProcAddress(dll, c"NtSetSystemInformation".as_ptr().cast()) }
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::Unsupported, "standby purge is unavailable")
        })?;
    type SetSystemInformation = unsafe extern "system" fn(u32, *mut c_void, u32) -> NTSTATUS;
    let set_info: SetSystemInformation = unsafe { std::mem::transmute(function) };
    if unsafe { SetThreadToken(null(), token.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    struct Revert;
    impl Drop for Revert {
        fn drop(&mut self) {
            if unsafe { RevertToSelf() } == 0 {
                std::process::abort();
            }
        }
    }
    let _guard = Revert;
    if Instant::now() >= deadline {
        return Err(timed_out());
    }
    const SYSTEM_MEMORY_LIST_INFORMATION: u32 = 80;
    let mut purge_standby_list = 4u32;
    let result = unsafe {
        set_info(
            SYSTEM_MEMORY_LIST_INFORMATION,
            (&mut purge_standby_list as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    if result < 0 {
        return Err(io::Error::other(format!(
            "standby purge failed (NTSTATUS {result:#010x})"
        )));
    }
    Ok(())
}

fn standby_token() -> io::Result<OwnedHandle> {
    let mut handle = null_mut();
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut handle) } != 0 {
        drop(unsafe { OwnedHandle::from_raw_handle(handle) });
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to replace an existing thread token",
        ));
    }
    if unsafe { GetLastError() } != ERROR_NO_TOKEN {
        return Err(io::Error::last_os_error());
    }
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY,
            &mut handle,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut copy = null_mut();
    if unsafe {
        DuplicateTokenEx(
            process.as_raw_handle(),
            TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES | TOKEN_IMPERSONATE,
            null(),
            SecurityImpersonation,
            TokenImpersonation,
            &mut copy,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let copy = unsafe { OwnedHandle::from_raw_handle(copy) };
    let mut luid = LUID::default();
    if unsafe { LookupPrivilegeValueW(null(), w!("SeProfileSingleProcessPrivilege"), &mut luid) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    let privileges = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    if unsafe {
        AdjustTokenPrivileges(
            copy.as_raw_handle(),
            0,
            &privileges,
            0,
            null_mut(),
            null_mut(),
        )
    } == 0
        || unsafe { GetLastError() } != ERROR_SUCCESS
    {
        return Err(io::Error::last_os_error());
    }
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_games_parents_children_system_and_anticheat() {
        let row = |pid, parent_pid, name: &str| ProcessEntry {
            pid,
            parent_pid,
            exe_name: name.to_owned(),
        };
        let entries = [
            row(10, 4, "explorer.exe"),
            row(20, 10, "steam.exe"),
            row(30, 20, "game.exe"),
            row(40, 20, "other.exe"),
            row(50, 30, "helper.exe"),
        ];
        assert_eq!(
            protected_tree(&entries, &BTreeSet::from([30])),
            BTreeSet::from([10, 20, 30, 50])
        );
        for name in [
            "LSASS.EXE",
            "audiodg.exe",
            "EasyAntiCheat_EOS.exe",
            "ace-game.exe",
            "FACEITClient.exe",
            "vgc.exe",
            "LegionAgent.exe",
        ] {
            assert!(protected_executable(name), "{name}");
        }
        assert!(!protected_executable("ordinary.exe"));
    }

    #[test]
    fn threshold_skips_without_purge_and_cooldown_has_a_hard_boundary() {
        let skip = mock_cleanup(MemoryCleanupMode::WorkingSetAndStandby, 59);
        assert_eq!(skip.skipped, Some(CleanupSkip::BelowThreshold));
        assert!(!skip.standby_purged);
        let trim = mock_cleanup(MemoryCleanupMode::WorkingSetOnly, 58);
        assert_eq!(trim.reclaimed_mb, 64);
        assert!(!trim.standby_purged);
        let mut cooldown = Cooldown::default();
        let now = Instant::now();
        assert!(cooldown.acquire(now));
        assert!(!cooldown.acquire(now + Duration::from_secs(59)));
        assert!(cooldown.acquire(now + COOLDOWN));
    }

    #[tokio::test]
    async fn disabled_never_reports_a_native_write() {
        let report = clean_memory(MemoryCleanupMode::Disabled, 0, &BTreeSet::new())
            .await
            .unwrap();
        assert_eq!(report.skipped, Some(CleanupSkip::Disabled));
        assert_eq!(report.trimmed_processes, 0);
        assert!(!report.standby_purged);
    }

    #[test]
    #[ignore = "opt-in native test: only trims this isolated test process"]
    fn trims_only_its_own_working_set() {
        let mut resident = vec![0u8; 32 * 1024 * 1024];
        for page in resident.chunks_mut(4096) {
            page[0] = 1;
        }
        std::hint::black_box(&resident);
        let before = to_mb(memory_status().unwrap().ullAvailPhys);
        assert_ne!(
            unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0) },
            0,
            "{}",
            io::Error::last_os_error()
        );
        let after = to_mb(memory_status().unwrap().ullAvailPhys);
        println!(
            "Own test process trimmed; observed available memory {before} -> {after} MiB; reclaimed {} MiB",
            after.saturating_sub(before)
        );
        std::hint::black_box(resident);
    }

    #[test]
    #[ignore = "read-only Windows memory telemetry smoke; never trims"]
    fn read_memory_status() {
        let status = memory_status().unwrap();
        assert!(status.ullTotalPhys > 0 && status.dwMemoryLoad <= 100);
        println!(
            "Memory load {}%; total {} MiB; available {} MiB",
            status.dwMemoryLoad,
            to_mb(status.ullTotalPhys),
            to_mb(status.ullAvailPhys)
        );
    }
}
