use std::{
    ffi::{OsStr, OsString},
    io,
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::ConvertSidToStringSidW, DuplicateTokenEx, GetTokenInformation,
        ImpersonateLoggedOnUser, RevertToSelf, SecurityImpersonation, TOKEN_DUPLICATE,
        TOKEN_ELEVATION, TOKEN_IMPERSONATE, TOKEN_QUERY, TOKEN_TYPE, TOKEN_USER, TokenElevation,
        TokenImpersonation, TokenUser,
    },
    System::Threading::{
        CREATE_NO_WINDOW, GetCurrentProcess, OpenProcess, OpenProcessToken,
        PROCESS_QUERY_LIMITED_INFORMATION,
    },
    UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
};

fn current() -> io::Result<OwnedHandle> {
    open_token(unsafe { GetCurrentProcess() }, TOKEN_QUERY)
}

fn open_token(
    process: windows_sys::Win32::Foundation::HANDLE,
    access: u32,
) -> io::Result<OwnedHandle> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(process, access, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

fn query<T>(token: &OwnedHandle, kind: i32, info: &mut T) -> io::Result<()> {
    let mut used = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            kind,
            (info as *mut T).cast(),
            size_of::<T>() as u32,
            &mut used,
        )
    } == 0
    {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(crate) fn agent_elevated() -> bool {
    current()
        .and_then(|token| is_elevated(&token))
        .unwrap_or(false)
}

fn is_elevated(token: &OwnedHandle) -> io::Result<bool> {
    let mut level = TOKEN_ELEVATION::default();
    query(token, TokenElevation, &mut level)?;
    Ok(level.TokenIsElevated != 0)
}

fn desktop_token() -> io::Result<Option<OwnedHandle>> {
    let token = current()?;
    if !is_elevated(&token)? {
        return Ok(None);
    }
    // A UAC linked token may be identification-only. Use the actual interactive shell's
    // primary token, after confirming it is non-elevated and belongs to this same account.
    let mut pid = 0;
    let hwnd = unsafe { GetShellWindow() };
    if hwnd.is_null() || unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } == 0 || pid == 0 {
        return Err(io::Error::other("no interactive desktop shell"));
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let shell = open_token(process.as_raw_handle(), TOKEN_QUERY | TOKEN_DUPLICATE)?;
    if is_elevated(&shell)? || token_sid(&shell)? != token_sid(&token)? {
        return Err(io::Error::other(
            "no ordinary desktop token for this account",
        ));
    }
    Ok(Some(shell))
}

pub fn require_same_account_elevation() -> io::Result<()> {
    if desktop_token()?.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "setup requires the elevated token of the desktop user",
        ));
    }
    Ok(())
}

pub fn confirm_unsigned_plugin(id: &str, fingerprint: &str, files: usize) -> io::Result<bool> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MessageBoxW,
    };
    require_same_account_elevation()?;
    let detail = format!(
        "允许本地未签名插件 {id} 以只读权限扫描已授权游戏库？\n\n文件数：{files}\nSHA-256：{fingerprint}"
    );
    let body = wide(std::ffi::OsStr::new(&detail));
    Ok(unsafe {
        MessageBoxW(
            null_mut(),
            body.as_ptr(),
            windows_sys::w!("Legion Rust · 授权本地插件"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST,
        ) == IDYES
    })
}

fn limited(kind: TOKEN_TYPE, access: u32) -> io::Result<Option<OwnedHandle>> {
    let Some(shell) = desktop_token()? else {
        return Ok(None);
    };
    let mut duplicate = null_mut();
    if unsafe {
        DuplicateTokenEx(
            shell.as_raw_handle(),
            access,
            null(),
            SecurityImpersonation,
            kind,
            &mut duplicate,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(Some(unsafe { OwnedHandle::from_raw_handle(duplicate) }))
}

// File operations in a user-writable directory must run with a limited token, even if an
// administrator Agent is serving the request. Run inside a synchronous worker, never across await.
pub fn as_user<T>(f: impl FnOnce() -> T) -> io::Result<T> {
    let Some(token) = limited(TokenImpersonation, TOKEN_IMPERSONATE | TOKEN_QUERY)? else {
        return Ok(f());
    };
    struct Revert;
    impl Drop for Revert {
        fn drop(&mut self) {
            if unsafe { RevertToSelf() } == 0 {
                std::process::abort();
            }
        }
    }
    if unsafe { ImpersonateLoggedOnUser(token.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _guard = Revert;
    Ok(f())
}

pub fn sid() -> io::Result<String> {
    token_sid(&current()?)
}

pub(super) fn process_sid(process: windows_sys::Win32::Foundation::HANDLE) -> io::Result<String> {
    token_sid(&open_token(process, TOKEN_QUERY)?)
}

fn token_sid(token: &OwnedHandle) -> io::Result<String> {
    let mut buffer = [0usize; 32];
    let mut len = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut len,
        )
    } == 0
        || (len as usize) < size_of::<TOKEN_USER>()
    {
        return Err(io::Error::last_os_error());
    }
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    let mut text = null_mut();
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let len = (0..)
        .take_while(|index| unsafe { *text.add(*index) != 0 })
        .count();
    let sid = OsString::from_wide(unsafe { std::slice::from_raw_parts(text, len) });
    unsafe {
        LocalFree(text.cast());
    }
    sid.into_string()
        .map_err(|_| io::Error::other("invalid user SID"))
}

pub fn launch_desktop(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("UI directory is unavailable"))?;
    if !path.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "LegionUI.exe is missing",
        ));
    }
    if desktop_token()?.is_none() {
        std::process::Command::new(path)
            .creation_flags(CREATE_NO_WINDOW)
            .current_dir(parent)
            .spawn()?;
        return Ok(());
    }
    launch_from_explorer(path, parent).map_err(io::Error::other)
}

fn launch_from_explorer(path: &Path, parent: &Path) -> windows::core::Result<()> {
    use windows::{
        Win32::{
            System::{
                Com::{
                    CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance,
                    CoInitializeEx, CoUninitialize, IServiceProvider,
                },
                Variant::VARIANT,
            },
            UI::Shell::{
                CSIDL_DESKTOP, IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows,
                SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH,
                ShellWindows,
            },
        },
        core::{BSTR, Interface},
    };
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let _apartment = Apartment;
    let file = BSTR::from_wide(&path.as_os_str().encode_wide().collect::<Vec<_>>());
    let work = BSTR::from_wide(&parent.as_os_str().encode_wide().collect::<Vec<_>>());
    // Ask the existing desktop Explorer to launch the UI. Creating a fresh Shell.Application
    // in this elevated process, or falling back to Command here, could elevate the UI.
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let mut hwnd = 0;
        let desktop: IServiceProvider = windows
            .FindWindowSW(
                &VARIANT::from(CSIDL_DESKTOP as i32),
                &VARIANT::default(),
                SWC_DESKTOP,
                &mut hwnd,
                SWFO_NEEDDISPATCH,
            )?
            .cast()?;
        let browser: IShellBrowser = desktop.QueryService(&SID_STopLevelBrowser)?;
        let view = browser.QueryActiveShellView()?;
        let dispatch: windows::Win32::System::Com::IDispatch =
            view.GetItemObject(SVGIO_BACKGROUND)?;
        let folder: IShellFolderViewDual = dispatch.cast()?;
        let shell: IShellDispatch2 = folder.Application()?.cast()?;
        shell.ShellExecute(
            &file,
            &VARIANT::default(),
            &VARIANT::from(work),
            &VARIANT::from(BSTR::from("open")),
            &VARIANT::from(1i32),
        )
    }
}

pub fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}
