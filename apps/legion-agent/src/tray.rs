use legion_common::{PerformanceMode, SHOW_DASHBOARD_MESSAGE};
use std::{
    ffi::OsString,
    io,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::{
            Shell::{
                NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
                Shell_NotifyIconW,
            },
            WindowsAndMessaging::*,
        },
    },
    w,
};

const ICON_MESSAGE: u32 = WM_APP + 1;
const CLASS: windows_sys::core::PCWSTR = w!("LegionRust.AgentTray");
const TIMER: usize = 1;

#[derive(Clone, Copy, Debug)]
pub enum TrayAction {
    Open,
    Mode(PerformanceMode),
    ToggleConservation,
    ToggleGameSchedulerPause,
    ToggleOverlay,
    Exit,
}

pub struct Tray {
    hwnd: usize,
    worker: Option<thread::JoinHandle<()>>,
}
struct Context {
    sender: mpsc::Sender<TrayAction>,
    scheduler_paused: watch::Receiver<Option<bool>>,
    overlay_enabled: watch::Receiver<bool>,
    taskbar_created: u32,
    session_stop: std::sync::Arc<tokio::sync::Notify>,
}

impl Tray {
    // Without a scheduler status source the action is shown but disabled.
    pub fn start(
        sender: mpsc::Sender<TrayAction>,
        scheduler_paused: watch::Receiver<Option<bool>>,
        overlay_enabled: watch::Receiver<bool>,
        session_stop: std::sync::Arc<tokio::sync::Notify>,
    ) -> io::Result<Self> {
        let (ready, result) = std::sync::mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("legion-tray".into())
            .spawn(move || {
                let mut data = Box::new(Context {
                    sender,
                    scheduler_paused,
                    overlay_enabled,
                    taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
                    session_stop,
                });
                let hwnd = window(&mut data);
                if ready
                    .send(
                        hwnd.as_ref()
                            .map(|handle| *handle as usize)
                            .map_err(|error| error.raw_os_error().unwrap_or(1)),
                    )
                    .is_err()
                {
                    if let Ok(handle) = hwnd {
                        unsafe {
                            DestroyWindow(handle);
                        }
                    }
                    return;
                }
                let Ok(hwnd) = hwnd else {
                    return;
                };
                unsafe {
                    // Explorer runs at medium integrity; allow only its two tray notifications.
                    ChangeWindowMessageFilterEx(hwnd, ICON_MESSAGE, MSGFLT_ALLOW, null_mut());
                    if data.taskbar_created != 0 {
                        ChangeWindowMessageFilterEx(
                            hwnd,
                            data.taskbar_created,
                            MSGFLT_ALLOW,
                            null_mut(),
                        );
                    }
                }
                register_icon(hwnd);
                let mut msg = MSG::default();
                unsafe {
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        DispatchMessageW(&msg);
                    }
                    if IsWindow(hwnd) != 0 {
                        DestroyWindow(hwnd);
                    }
                    let module = GetModuleHandleW(null());
                    UnregisterClassW(CLASS, module);
                }
            })?;
        let hwnd = result
            .recv()
            .map_err(|_| io::Error::other("tray thread did not initialize"))?
            .map_err(io::Error::from_raw_os_error)?;
        Ok(Self {
            hwnd,
            worker: Some(worker),
        })
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // End a modal menu first; shutdown must not wait for the user to close a popup.
        unsafe {
            PostMessageW(self.hwnd as HWND, WM_CANCELMODE, 0, 0);
            PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn window(data: &mut Context) -> io::Result<HWND> {
    // Hidden top-level window so we can receive Explorer's TaskbarCreated broadcast.
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: CLASS,
            lpfnWndProc: Some(window_proc),
            ..Default::default()
        };
        if instance.is_null() || RegisterClassW(&class) == 0 {
            return Err(io::Error::last_os_error());
        }
        let handle = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            null(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            (data as *mut Context).cast(),
        );
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(handle)
        }
    }
}

fn icon(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut icon = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: ICON_MESSAGE,
        hIcon: unsafe { LoadIconW(null_mut(), IDI_APPLICATION) },
        ..Default::default()
    };
    for (slot, name) in icon.szTip.iter_mut().zip("Legion Rust".encode_utf16()) {
        *slot = name;
    }
    icon
}

fn register_icon(hwnd: HWND) {
    unsafe {
        if Shell_NotifyIconW(NIM_ADD, &icon(hwnd)) != 0 {
            KillTimer(hwnd, TIMER);
            tracing::debug!("Legion Rust notification icon registered");
        } else {
            SetTimer(hwnd, TIMER, 3000, None);
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let params = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, params.lpCreateParams as isize);
        }
        return 1;
    }
    let context = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Context;
    if !context.is_null() {
        if msg == WM_QUERYENDSESSION {
            return 1;
        }
        if msg == WM_ENDSESSION && wparam != 0 {
            unsafe { (*context).session_stop.notify_one() };
            return 0;
        }
        if msg == WM_DESTROY {
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &icon(hwnd));
                KillTimer(hwnd, TIMER);
                PostQuitMessage(0);
            }
            return 0;
        }
        if msg == WM_TIMER || msg == unsafe { (*context).taskbar_created } && msg != 0 {
            register_icon(hwnd);
            return 0;
        }
        if msg == ICON_MESSAGE && wparam == 1 {
            // Copy the sender before TrackPopupMenu starts a nested message loop.
            let sender = unsafe { (*context).sender.clone() };
            let action = match lparam as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => Some(TrayAction::Open),
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    // Copy the status before TrackPopupMenu can dispatch nested messages.
                    let paused = unsafe { *(*context).scheduler_paused.borrow() };
                    let overlay_enabled = unsafe { *(*context).overlay_enabled.borrow() };
                    menu(hwnd, paused, overlay_enabled)
                }
                _ => None,
            };
            if let Some(action) = action {
                let _ = sender.try_send(action);
            }
            return 0;
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn menu(hwnd: HWND, scheduler_paused: Option<bool>, overlay_enabled: bool) -> Option<TrayAction> {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        AppendMenuW(menu, MF_STRING, 1, w!("打开 Legion Rust"));
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, 2, w!("安静模式"));
        AppendMenuW(menu, MF_STRING, 3, w!("均衡模式"));
        AppendMenuW(menu, MF_STRING, 4, w!("野兽模式"));
        AppendMenuW(menu, MF_STRING, 5, w!("切换电池养护"));
        let (flags, label) = match scheduler_paused {
            Some(true) => (MF_STRING, w!("游戏调度：恢复")),
            Some(false) => (MF_STRING, w!("游戏调度：暂停")),
            None => (MF_STRING | MF_GRAYED, w!("游戏调度：未启用")),
        };
        AppendMenuW(menu, flags, 7, label);
        let (flags, label) = if overlay_enabled {
            (MF_STRING | MF_CHECKED, w!("隐藏悬浮监控"))
        } else {
            (MF_STRING, w!("显示悬浮监控"))
        };
        AppendMenuW(menu, flags, 8, label);
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, 6, w!("退出后台 Agent"));
        let mut point = POINT::default();
        GetCursorPos(&mut point);
        SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            point.x,
            point.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(menu);
        PostMessageW(hwnd, WM_NULL, 0, 0);
        match command {
            1 => Some(TrayAction::Open),
            2 => Some(TrayAction::Mode(PerformanceMode::Quiet)),
            3 => Some(TrayAction::Mode(PerformanceMode::Balanced)),
            4 => Some(TrayAction::Mode(PerformanceMode::Performance)),
            5 => Some(TrayAction::ToggleConservation),
            6 => Some(TrayAction::Exit),
            7 if scheduler_paused.is_some() => Some(TrayAction::ToggleGameSchedulerPause),
            8 => Some(TrayAction::ToggleOverlay),
            _ => None,
        }
    }
}

pub struct Desktop {
    exe: PathBuf,
    last_launch: Option<Instant>,
}
impl Desktop {
    pub fn next_to(agent: &Path) -> Self {
        Self {
            exe: agent.with_file_name("LegionUI.exe"),
            last_launch: None,
        }
    }

    pub fn open(&mut self) -> io::Result<()> {
        let mut found = Candidate {
            exe: &self.exe,
            hwnd: null_mut(),
        };
        unsafe {
            EnumWindows(
                Some(find_ui),
                (&mut found as *mut Candidate).cast::<()>() as isize,
            );
        }
        if !found.hwnd.is_null() {
            let name: Vec<u16> = SHOW_DASHBOARD_MESSAGE.encode_utf16().chain([0]).collect();
            unsafe {
                let message = RegisterWindowMessageW(name.as_ptr());
                if message == 0 || PostMessageW(found.hwnd, message, 0, 0) == 0 {
                    return Err(io::Error::last_os_error());
                }
                if IsIconic(found.hwnd) != 0 {
                    ShowWindowAsync(found.hwnd, SW_RESTORE);
                }
                SetForegroundWindow(found.hwnd);
            }
            return Ok(());
        }
        if self
            .last_launch
            .is_some_and(|previous| previous.elapsed() < Duration::from_millis(800))
        {
            return Ok(());
        }
        legion_hal::backends::interactive_user::launch_desktop(&self.exe)?;
        tracing::info!("requested LegionUI from the ordinary desktop shell");
        self.last_launch = Some(Instant::now());
        Ok(())
    }
}

struct Candidate<'a> {
    exe: &'a Path,
    hwnd: HWND,
}
unsafe extern "system" fn find_ui(hwnd: HWND, param: LPARAM) -> i32 {
    let candidate = unsafe { &mut *(param as *mut Candidate<'_>) };
    let mut title = [0u16; 32];
    let len = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) } as usize;
    if title[..len]
        .iter()
        .copied()
        .ne("Legion Rust".encode_utf16())
    {
        return 1;
    }
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return 1;
    }
    let process = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut out = vec![0u16; 32768];
    let mut len = out.len() as u32;
    if unsafe { QueryFullProcessImageNameW(process.as_raw_handle(), 0, out.as_mut_ptr(), &mut len) }
        == 0
    {
        return 1;
    }
    if !OsString::from_wide(&out[..len as usize]).eq_ignore_ascii_case(candidate.exe.as_os_str()) {
        return 1;
    }
    candidate.hwnd = hwnd;
    0
}
