use std::{
    collections::BTreeSet,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
};

use windows_sys::Win32::{
    Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
    System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    },
};

pub fn running(games: &[String]) -> io::Result<BTreeSet<String>> {
    // A local read-only snapshot supplies executable basenames without command lines.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = BTreeSet::new();
    let mut has_entry = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } != 0;
    while has_entry {
        let size = entry
            .szExeFile
            .iter()
            .position(|&character| character == 0)
            .unwrap_or(entry.szExeFile.len());
        let exe = String::from_utf16_lossy(&entry.szExeFile[..size]).to_ascii_lowercase();
        if games.binary_search(&exe).is_ok() {
            found.insert(exe);
        }
        has_entry = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } != 0;
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(error);
    }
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
        let expected = |p: &std::path::Path| p.to_string_lossy().to_ascii_lowercase();
        let canonical = fixture.path.canonicalize().unwrap();
        let sid = super::super::interactive_user::sid().unwrap();
        let wrong = canonical
            .parent()
            .unwrap()
            .join("not-the-same-directory")
            .join(canonical.file_name().unwrap());
        stop_matching(&BTreeSet::from([expected(&wrong)]), &sid).unwrap();
        stop_matching(
            &BTreeSet::from([expected(&canonical)]),
            "S-1-5-18-do-not-match",
        )
        .unwrap();
        assert!(fixture.child.try_wait().unwrap().is_none());
        stop_matching(&BTreeSet::from([expected(&canonical)]), &sid).unwrap();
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
