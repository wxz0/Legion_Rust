use std::{
    collections::BTreeSet,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::PathBuf,
};

use windows_sys::Win32::{
    Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
    System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    },
};

/// Candidate names are lowercased once by the detector and only these processes are opened.
#[derive(Default)]
pub struct MatchIndex {
    pub executables: BTreeSet<String>,
    pub pids: BTreeSet<u32>,
}

#[derive(Clone, Debug)]
pub struct ProcessInfo {
    pub pid: u32,
    pub exe_name: String,
    pub full_path: Option<PathBuf>,
    pub creation_time: Option<u64>,
}

#[derive(Clone, Debug)]
pub(super) struct ProcessEntry {
    pub pid: u32,
    pub parent_pid: u32,
    pub exe_name: String,
}

fn write_lowercase_utf16(raw: &[u16], out: &mut String, ascii_only: bool) {
    out.clear();
    let end = raw.iter().position(|&ch| ch == 0).unwrap_or(raw.len());
    let name = &raw[..end];
    if ascii_only || name.iter().all(|&unit| unit <= 0x7f) {
        out.extend(std::char::decode_utf16(name.iter().copied()).map(|ch| {
            ch.unwrap_or(char::REPLACEMENT_CHARACTER)
                .to_ascii_lowercase()
        }));
    } else {
        // Keep whole-string Unicode casing consistent with configured names and Win32 paths.
        out.push_str(&String::from_utf16_lossy(name).to_lowercase());
    }
}

fn for_each_process(mut visit: impl FnMut(&PROCESSENTRY32W)) -> io::Result<()> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } != 0;
    while more {
        visit(&entry);
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } != 0;
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(error);
    }
    Ok(())
}

pub(super) fn snapshot_entries() -> io::Result<Vec<ProcessEntry>> {
    let mut entries = Vec::new();
    for_each_process(|entry| {
        let mut exe_name = String::new();
        write_lowercase_utf16(&entry.szExeFile, &mut exe_name, false);
        entries.push(ProcessEntry {
            pid: entry.th32ProcessID,
            parent_pid: entry.th32ParentProcessID,
            exe_name,
        });
    })?;
    Ok(entries)
}

pub(super) fn query_image(handle: &OwnedHandle) -> io::Result<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::{
        Foundation::ERROR_INSUFFICIENT_BUFFER, System::Threading::QueryFullProcessImageNameW,
    };
    let mut image = vec![0u16; 512];
    loop {
        let mut used = image.len() as u32;
        if unsafe {
            QueryFullProcessImageNameW(handle.as_raw_handle(), 0, image.as_mut_ptr(), &mut used)
        } != 0
        {
            return Ok(PathBuf::from(OsString::from_wide(&image[..used as usize])));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) || image.len() >= 32_768 {
            return Err(error);
        }
        image.resize(image.len() * 2, 0);
    }
}

pub(super) fn session_id(pid: u32) -> Option<u32> {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let mut id = 0;
    (unsafe { ProcessIdToSessionId(pid, &mut id) } != 0).then_some(id)
}

pub fn enumerate_matching(index: &MatchIndex) -> io::Result<Vec<ProcessInfo>> {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::Threading::{
            GetCurrentProcessId, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    };
    if index.executables.is_empty() && index.pids.is_empty() {
        return Ok(Vec::new());
    }
    let own_session =
        session_id(unsafe { GetCurrentProcessId() }).ok_or_else(io::Error::last_os_error)?;
    let has_executables = !index.executables.is_empty();
    let mut exe_buf = String::with_capacity(64);
    let mut result = Vec::new();
    for_each_process(|entry| {
        let pid = entry.th32ProcessID;
        let pid_match = index.pids.contains(&pid);
        if !pid_match && !has_executables {
            return;
        }
        write_lowercase_utf16(&entry.szExeFile, &mut exe_buf, false);
        if !(pid_match || index.executables.contains(exe_buf.as_str()))
            || session_id(pid) != Some(own_session)
        {
            return;
        }
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        let (full_path, creation_time) = if handle.is_null() {
            (None, None)
        } else {
            let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
            let creation_time = if pid_match {
                let [mut creation, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
                (unsafe {
                    GetProcessTimes(
                        handle.as_raw_handle(),
                        &mut creation,
                        &mut exit,
                        &mut kernel,
                        &mut user,
                    )
                } != 0)
                    .then(|| {
                        u64::from(creation.dwHighDateTime) << 32 | u64::from(creation.dwLowDateTime)
                    })
            } else {
                None
            };
            (query_image(&handle).ok(), creation_time)
        };
        if full_path
            .as_ref()
            .and_then(|path| path.file_name())
            .is_some_and(|name| name.to_string_lossy().to_lowercase() != exe_buf)
        {
            return; // The PID may have been recycled between the snapshot and OpenProcess.
        }
        result.push(ProcessInfo {
            pid,
            exe_name: exe_buf.clone(),
            full_path,
            creation_time,
        });
    })?;
    Ok(result)
}

pub fn foreground_pid() -> Option<u32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };
    let window = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    if !window.is_null() {
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
    }
    (pid != 0).then_some(pid)
}

pub fn running(games: &[String]) -> io::Result<BTreeSet<String>> {
    // A local read-only snapshot supplies executable basenames without command lines.
    if games.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut exe_buf = String::with_capacity(64);
    let mut found = BTreeSet::new();
    for_each_process(|entry| {
        write_lowercase_utf16(&entry.szExeFile, &mut exe_buf, true);
        if games.binary_search(&exe_buf).is_ok() {
            found.insert(exe_buf.clone());
        }
    })?;
    Ok(found)
}

pub(super) fn terminate_by_names(
    names: &[&str],
    path_filter: impl Fn(&str, &str) -> bool,
) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::ERROR_INVALID_PARAMETER,
        System::Threading::{
            GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
            QueryFullProcessImageNameW, TerminateProcess,
        },
    };
    if names.is_empty() {
        return Ok(());
    }
    let self_pid = unsafe { GetCurrentProcessId() };
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } != 0;
    let mut first_error = None;
    while more {
        if entry.th32ProcessID != self_pid {
            let size = entry
                .szExeFile
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..size]).to_ascii_lowercase();
            if names.iter().any(|&target| target == name) {
                let handle = unsafe {
                    OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                        0,
                        entry.th32ProcessID,
                    )
                };
                if !handle.is_null() {
                    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
                    let mut image = [0u16; 1024];
                    let mut used = image.len() as u32;
                    let allowed = if unsafe {
                        QueryFullProcessImageNameW(
                            handle.as_raw_handle(),
                            0,
                            image.as_mut_ptr(),
                            &mut used,
                        )
                    } != 0
                    {
                        let image =
                            String::from_utf16_lossy(&image[..used as usize]).to_ascii_lowercase();
                        path_filter(&name, &image)
                    } else {
                        false
                    };
                    if allowed && unsafe { TerminateProcess(handle.as_raw_handle(), 0) } == 0 {
                        first_error.get_or_insert_with(io::Error::last_os_error);
                    }
                } else {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(ERROR_INVALID_PARAMETER as i32) {
                        first_error.get_or_insert(error);
                    }
                }
            }
        }
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } != 0;
    }
    first_error.map_or(Ok(()), Err)
}

// Stop only known executables whose full paths and owner match this desktop user. Open
// one handle and validate through that handle before termination to avoid PID reuse.
pub(super) fn stop_matching(paths: &BTreeSet<String>, sid: &str) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::ERROR_INVALID_PARAMETER,
        System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
            QueryFullProcessImageNameW, TerminateProcess,
        },
    };
    if paths.is_empty() {
        return Ok(());
    }
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } != 0;
    let mut first_error = None;
    while more {
        let size = entry
            .szExeFile
            .iter()
            .position(|&ch| ch == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..size]).to_ascii_lowercase();
        if paths
            .iter()
            .any(|path| path.rsplit('\\').next() == Some(name.as_str()))
        {
            let handle = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                    0,
                    entry.th32ProcessID,
                )
            };
            if !handle.is_null() {
                let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
                let mut image = [0u16; 1024];
                let mut used = image.len() as u32;
                if unsafe {
                    QueryFullProcessImageNameW(
                        handle.as_raw_handle(),
                        0,
                        image.as_mut_ptr(),
                        &mut used,
                    )
                } != 0
                {
                    let image =
                        String::from_utf16_lossy(&image[..used as usize]).to_ascii_lowercase();
                    if paths.contains(&format!(r"\\?\{image}"))
                        && super::interactive_user::process_sid(handle.as_raw_handle())
                            .as_deref()
                            .ok()
                            == Some(sid)
                        && unsafe { TerminateProcess(handle.as_raw_handle(), 0) } == 0
                    {
                        first_error.get_or_insert_with(io::Error::last_os_error);
                    }
                }
            } else {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_INVALID_PARAMETER as i32) {
                    first_error.get_or_insert(error);
                }
            }
        }
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } != 0;
    }
    first_error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod startup_process_tests {
    use super::*;
    use std::{
        fs,
        process::{Child, Command},
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    #[test]
    #[ignore = "spawned as a private process fixture by exact-image termination test"]
    fn child_wait() {
        assert!(std::env::var_os("LEGION_PRIVATE_PROCESS_FIXTURE").is_some());
        thread::sleep(Duration::from_secs(15));
    }

    struct Fixture {
        child: Child,
        path: std::path::PathBuf,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = fs::remove_file(&self.path);
        }
    }

    #[test]
    fn startup_termination_matches_exact_image_and_account() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "legion-process-test-{}-{nonce}.exe",
            std::process::id()
        ));
        fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
        let mut fixture = Fixture {
            child: Command::new(&path)
                .args([
                    "--ignored",
                    "--exact",
                    "backends::processes::startup_process_tests::child_wait",
                ])
                .env("LEGION_PRIVATE_PROCESS_FIXTURE", "1")
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap(),
            path,
        };
        let victim = MatchIndex {
            pids: [fixture.child.id()].into(),
            ..Default::default()
        };
        let until = Instant::now() + Duration::from_secs(5);
        let image = loop {
            if let Some(image) = enumerate_matching(&victim)
                .unwrap()
                .into_iter()
                .find_map(|process| process.full_path)
            {
                break image;
            }
            assert!(
                Instant::now() < until && fixture.child.try_wait().unwrap().is_none(),
                "fixture process did not report its image"
            );
            thread::sleep(Duration::from_millis(30));
        };
        assert_eq!(
            image.canonicalize().unwrap(),
            fixture.path.canonicalize().unwrap()
        );
        // The temporary directory can be a DOS short path on hosted Windows runners.
        let expected = |path: &std::path::Path| {
            format!(r"\\?\{}", path.to_string_lossy().to_ascii_lowercase())
        };
        let sid = super::super::interactive_user::sid().unwrap();
        let wrong = image
            .parent()
            .unwrap()
            .join("not-the-same-directory")
            .join(image.file_name().unwrap());
        stop_matching(&BTreeSet::from([expected(&wrong)]), &sid).unwrap();
        stop_matching(&BTreeSet::from([expected(&image)]), "S-1-5-18-do-not-match").unwrap();
        assert!(fixture.child.try_wait().unwrap().is_none());
        stop_matching(&BTreeSet::from([expected(&image)]), &sid).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            if fixture.child.try_wait().unwrap().is_some() {
                break;
            }
            assert!(
                Instant::now() < until,
                "exact matching fixture did not exit"
            );
            thread::sleep(Duration::from_millis(30));
        }
    }
}

#[cfg(test)]
mod matching_tests {
    use super::*;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    #[test]
    fn reads_image_only_as_a_matching_candidate() {
        let own = unsafe { GetCurrentProcessId() };
        assert!(
            enumerate_matching(&MatchIndex::default())
                .unwrap()
                .is_empty()
        );
        let candidates = enumerate_matching(&MatchIndex {
            pids: [own].into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].pid, own);
        assert!(candidates[0].creation_time.is_some_and(|time| time > 0));
        assert!(
            candidates[0]
                .full_path
                .as_ref()
                .is_some_and(|path| path.extension().is_some_and(|ext| ext == "exe"))
        );
        let exe_name = candidates[0].exe_name.clone();
        let by_name = enumerate_matching(&MatchIndex {
            executables: [exe_name].into(),
            ..Default::default()
        })
        .unwrap();
        assert!(by_name.iter().any(|process| process.pid == own));
    }

    #[test]
    fn matching_preserves_automation_and_scheduler_name_casing() {
        let mut name = String::new();
        let raw: Vec<_> = "Élite.EXE\0".encode_utf16().collect();
        write_lowercase_utf16(&raw, &mut name, true);
        assert_eq!(name, "Élite.exe");

        let raw: Vec<_> = "ΟΣ1.EXE".encode_utf16().collect();
        write_lowercase_utf16(&raw, &mut name, false);
        assert_eq!(name, "ος1.exe");
    }
}
