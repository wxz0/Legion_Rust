//! Passive Win32 performance monitor, owned by the Agent.

mod layout;
mod paint;
#[cfg(test)]
mod tests;

use std::{
    cell::{Cell, RefCell},
    io,
    ptr::{null, null_mut},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
};

use legion_common::{
    Telemetry,
    overlay::{OverlayAnchor, OverlayConfig},
};
use legion_hal::backends::fps_etw::FpsReading;
use tokio::sync::mpsc::UnboundedSender;
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, SYSTEMTIME, WPARAM},
        Graphics::Gdi::{
            GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
            MonitorFromWindow,
        },
        System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetLocalTime},
        UI::{
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
                SetThreadDpiAwarenessContext,
            },
            Input::KeyboardAndMouse::{
                MOD_ALT, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, ReleaseCapture, SetCapture,
                UnregisterHotKey,
            },
            Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState},
            WindowsAndMessaging::*,
        },
    },
    w,
};

use self::paint::{Placement, Renderer};

const CLASS: windows_sys::core::PCWSTR = w!("LegionRust.PerformanceOverlay");
const UPDATE: u32 = WM_APP + 1;
const SET_HOTKEY: u32 = WM_APP + 2;
const RAISE: u32 = WM_APP + 3;
const HOTKEY_ID: i32 = 1;
const EX_STYLE: u32 =
    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT;

pub struct OverlayFrame {
    pub config: OverlayConfig,
    pub telemetry: Telemetry,
    pub fps: FpsReading,
    pub drag_unlocked: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum OverlayEvent {
    Position { x: i32, y: i32 },
    Lock,
    RenderFailed,
    Toggle,
}

enum Update {
    Frame(OverlayFrame),
    Hide,
}

type Mailbox = Arc<Mutex<Option<Update>>>;

pub struct OverlayHost {
    hwnd: usize,
    pending: Mailbox,
    worker: Option<JoinHandle<()>>,
}

impl OverlayHost {
    pub fn start(events: UnboundedSender<OverlayEvent>) -> io::Result<Self> {
        let pending = Arc::new(Mutex::new(None));
        let mailbox = pending.clone();
        let (ready, result) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("legion-overlay".into())
            .spawn(move || run_window(mailbox, events, ready))?;
        match result.recv() {
            Ok(Ok(hwnd)) => Ok(Self {
                hwnd,
                pending,
                worker: Some(worker),
            }),
            result => {
                let _ = worker.join();
                Err(result
                    .ok()
                    .and_then(Result::err)
                    .unwrap_or_else(|| io::Error::other("overlay thread did not initialize")))
            }
        }
    }

    pub fn update(&self, frame: Option<OverlayFrame>) -> bool {
        let Ok(mut pending) = self.pending.lock() else {
            return false;
        };
        let posted = pending.is_some();
        *pending = Some(frame.map_or(Update::Hide, Update::Frame));
        if !posted && unsafe { PostMessageW(self.hwnd as HWND, UPDATE, 0, 0) } == 0 {
            pending.take();
            return false;
        }
        true
    }

    pub fn set_hotkey(&self, key: Option<char>) {
        let key = key.map_or(0, |key| key as usize);
        unsafe { PostMessageW(self.hwnd as HWND, SET_HOTKEY, key, 0) };
    }

    pub fn raise(&self) {
        unsafe { PostMessageW(self.hwnd as HWND, RAISE, 0, 0) };
    }
}

pub fn exclusive_fullscreen_active() -> bool {
    let mut state = 0;
    unsafe {
        SHQueryUserNotificationState(&mut state) == 0 && state == QUNS_RUNNING_D3D_FULL_SCREEN
    }
}

impl Drop for OverlayHost {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            if !worker.is_finished() {
                unsafe {
                    if PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0) == 0 {
                        SendMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
                    }
                }
            }
            let _ = worker.join();
        }
    }
}

#[derive(Eq, PartialEq)]
struct Painted {
    config: OverlayConfig,
    groups: Vec<layout::Group>,
    work: (i32, i32, i32, i32),
    dpi: u32,
    unlocked: bool,
}

struct Context {
    pending: Mailbox,
    events: UnboundedSender<OverlayEvent>,
    renderer: RefCell<Renderer>,
    painted: RefCell<Option<Painted>>,
    unlocked: Cell<bool>,
    drag_offset: Cell<Option<POINT>>,
}

fn run_window(
    pending: Mailbox,
    events: UnboundedSender<OverlayEvent>,
    ready: mpsc::SyncSender<io::Result<usize>>,
) {
    let context = Box::new(Context {
        pending,
        events,
        renderer: RefCell::default(),
        painted: RefCell::default(),
        unlocked: Cell::new(false),
        drag_offset: Cell::new(None),
    });
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: CLASS,
            lpfnWndProc: Some(window_proc),
            hCursor: LoadCursorW(null_mut(), IDC_SIZEALL),
            ..Default::default()
        };
        if instance.is_null() || RegisterClassW(&class) == 0 {
            let _ = ready.send(Err(io::Error::last_os_error()));
            return;
        }
        let hwnd = CreateWindowExW(
            EX_STYLE,
            CLASS,
            null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            (&raw const *context).cast(),
        );
        let result = if hwnd.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(hwnd as usize)
        };
        if ready.send(result).is_ok() && !hwnd.is_null() {
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&msg);
            }
        }
        if !hwnd.is_null() && IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
        UnregisterClassW(CLASS, instance);
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let data = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, data.lpCreateParams as isize) };
        return 1;
    }
    let context = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Context;
    if let Some(context) = unsafe { context.as_ref() } {
        match message {
            SET_HOTKEY => {
                unsafe { UnregisterHotKey(hwnd, HOTKEY_ID) };
                if wparam != 0
                    && unsafe {
                        RegisterHotKey(
                            hwnd,
                            HOTKEY_ID,
                            MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                            wparam as u32,
                        )
                    } == 0
                {
                    tracing::debug!(error = %io::Error::last_os_error(), "overlay hotkey unavailable");
                }
                return 0;
            }
            WM_HOTKEY if wparam == HOTKEY_ID as usize => {
                let _ = context.events.send(OverlayEvent::Toggle);
                return 0;
            }
            UPDATE => {
                let update = context
                    .pending
                    .lock()
                    .ok()
                    .and_then(|mut pending| pending.take());
                match update {
                    Some(Update::Frame(frame)) => {
                        if let Err(error) = draw(hwnd, context, frame) {
                            tracing::warn!(%error, "performance overlay render failed");
                            hide(hwnd, context);
                            let _ = context.events.send(OverlayEvent::RenderFailed);
                        }
                    }
                    Some(Update::Hide) => hide(hwnd, context),
                    None => {}
                }
                return 0;
            }
            RAISE => {
                if context.painted.borrow().is_some() && context.drag_offset.get().is_none() {
                    unsafe { ensure_topmost(hwnd) };
                }
                return 0;
            }
            WM_DISPLAYCHANGE => {
                context.painted.replace(None);
                return 0;
            }
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_NCHITTEST if !context.unlocked.get() => return HTTRANSPARENT as LRESULT,
            WM_LBUTTONDOWN if context.unlocked.get() => begin_drag(hwnd, context),
            WM_MOUSEMOVE if context.drag_offset.get().is_some() => move_drag(hwnd, context),
            WM_LBUTTONUP if context.drag_offset.get().is_some() => {
                move_drag(hwnd, context);
                lock_drag(hwnd, context);
                let mut rect = RECT::default();
                let event = if unsafe { GetWindowRect(hwnd, &mut rect) } != 0 {
                    OverlayEvent::Position {
                        x: rect.left,
                        y: rect.top,
                    }
                } else {
                    OverlayEvent::Lock
                };
                let _ = context.events.send(event);
            }
            WM_RBUTTONUP if context.unlocked.get() => {
                lock_drag(hwnd, context);
                let _ = context.events.send(OverlayEvent::Lock);
            }
            WM_CAPTURECHANGED if context.drag_offset.get().is_some() => {
                context.drag_offset.set(None);
                set_unlocked(hwnd, context, false);
                let _ = context.events.send(OverlayEvent::Lock);
            }
            WM_DESTROY => unsafe {
                UnregisterHotKey(hwnd, HOTKEY_ID);
                PostQuitMessage(0);
            },
            _ => return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn placement(point: POINT) -> io::Result<Placement> {
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    placement_for_monitor(monitor, false)
}

fn placement_for_config(hwnd: HWND, config: &OverlayConfig) -> io::Result<Placement> {
    if config.anchor == OverlayAnchor::Custom {
        return placement(POINT {
            x: config.custom_x,
            y: config.custom_y,
        });
    }
    let foreground = unsafe { GetForegroundWindow() };
    if !foreground.is_null() && foreground != hwnd && !is_desktop_shell_window(foreground) {
        let monitor = unsafe { MonitorFromWindow(foreground, MONITOR_DEFAULTTONEAREST) };
        if !monitor.is_null() {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
                let mut rect = RECT::default();
                let fullscreen = unsafe { GetWindowRect(foreground, &mut rect) } != 0
                    && rect_covers(rect, info.rcMonitor);
                return placement_for_monitor(monitor, fullscreen);
            }
        }
    }
    placement(POINT::default())
}

fn placement_for_monitor(monitor: HMONITOR, fullscreen: bool) -> io::Result<Placement> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if monitor.is_null() || unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let (mut dpi, mut y) = (96, 96);
    unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut y) };
    Ok(Placement {
        work: if fullscreen {
            info.rcMonitor
        } else {
            info.rcWork
        },
        dpi,
    })
}

fn rect_covers(window: RECT, monitor: RECT) -> bool {
    window.left <= monitor.left
        && window.top <= monitor.top
        && window.right >= monitor.right
        && window.bottom >= monitor.bottom
}

fn is_desktop_shell_window(hwnd: HWND) -> bool {
    unsafe {
        if hwnd == GetDesktopWindow() || hwnd == GetShellWindow() {
            return true;
        }
        let mut class = [0u16; 32];
        let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
        if len <= 0 {
            return false;
        }
        let name = String::from_utf16_lossy(&class[..len as usize]);
        matches!(name.as_str(), "Progman" | "WorkerW")
    }
}

unsafe fn is_window_above(hwnd: HWND, target: HWND) -> bool {
    if target.is_null() || target == hwnd {
        return false;
    }
    let mut current = unsafe { GetWindow(hwnd, GW_HWNDPREV) };
    for _ in 0..256 {
        if current.is_null() {
            return false;
        }
        if current == target {
            return true;
        }
        current = unsafe { GetWindow(current, GW_HWNDPREV) };
    }
    false
}

unsafe fn ensure_topmost(hwnd: HWND) {
    if unsafe { IsWindowVisible(hwnd) } == 0 {
        unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    }
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    let foreground = unsafe { GetForegroundWindow() };
    if (style & WS_EX_TOPMOST) == 0 || unsafe { is_window_above(hwnd, foreground) } {
        unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }
}

fn draw(hwnd: HWND, context: &Context, frame: OverlayFrame) -> io::Result<()> {
    if context.drag_offset.get().is_some() && frame.drag_unlocked {
        return Ok(());
    }
    let config = frame.config;
    let clock = config.metrics.clock.then(|| {
        let mut time = SYSTEMTIME::default();
        unsafe { GetLocalTime(&mut time) };
        (time.wHour, time.wMinute)
    });
    let groups = layout::groups(&config, frame.telemetry, frame.fps, clock);
    if groups.is_empty() {
        hide(hwnd, context);
        return Ok(());
    }
    let placement = placement_for_config(hwnd, &config)?;
    let work = placement.work;
    let painted = Painted {
        config,
        groups,
        work: (work.left, work.top, work.right, work.bottom),
        dpi: placement.dpi,
        unlocked: frame.drag_unlocked,
    };
    if context.painted.borrow().as_ref() == Some(&painted) {
        unsafe { ensure_topmost(hwnd) };
        return Ok(());
    }
    if !frame.drag_unlocked {
        lock_drag(hwnd, context);
    }
    if let Ok(mut renderer) = context.renderer.try_borrow_mut() {
        renderer.draw(
            hwnd,
            &painted.config,
            &painted.groups,
            placement,
            painted.unlocked,
        )?;
    }
    context.painted.replace(Some(painted));
    set_unlocked(hwnd, context, frame.drag_unlocked);
    unsafe { ensure_topmost(hwnd) };
    Ok(())
}

fn hide(hwnd: HWND, context: &Context) {
    lock_drag(hwnd, context);
    context.painted.replace(None);
    context.renderer.replace(Renderer::default());
    unsafe { ShowWindow(hwnd, SW_HIDE) };
}

fn set_unlocked(hwnd: HWND, context: &Context, unlocked: bool) {
    if context.unlocked.replace(unlocked) != unlocked {
        let style = if unlocked {
            EX_STYLE & !WS_EX_TRANSPARENT
        } else {
            EX_STYLE
        };
        unsafe { SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style as isize) };
    }
}

fn lock_drag(hwnd: HWND, context: &Context) {
    if context.drag_offset.take().is_some() {
        unsafe { ReleaseCapture() };
    }
    set_unlocked(hwnd, context, false);
}

fn begin_drag(hwnd: HWND, context: &Context) {
    let (mut cursor, mut rect) = (POINT::default(), RECT::default());
    if unsafe { GetCursorPos(&mut cursor) != 0 && GetWindowRect(hwnd, &mut rect) != 0 } {
        context.drag_offset.set(Some(POINT {
            x: cursor.x - rect.left,
            y: cursor.y - rect.top,
        }));
        unsafe { SetCapture(hwnd) };
    }
}

fn move_drag(hwnd: HWND, context: &Context) {
    let Some(offset) = context.drag_offset.get() else {
        return;
    };
    let (mut cursor, mut rect) = (POINT::default(), RECT::default());
    if unsafe { GetCursorPos(&mut cursor) == 0 || GetWindowRect(hwnd, &mut rect) == 0 } {
        return;
    }
    let Ok(placement) = placement(cursor) else {
        return;
    };
    let position = layout::clamp(
        POINT {
            x: cursor.x - offset.x,
            y: cursor.y - offset.y,
        },
        placement.work,
        SIZE {
            cx: rect.right - rect.left,
            cy: rect.bottom - rect.top,
        },
    );
    unsafe {
        SetWindowPos(
            hwnd,
            null_mut(),
            position.x,
            position.y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}
