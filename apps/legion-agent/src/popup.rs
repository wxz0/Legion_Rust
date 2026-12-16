//! A single passive notification window on a dedicated Win32 message thread.

mod paint;
pub(crate) use paint::{Buffer, rounded_rect_sdf};

use std::{
    cell::RefCell,
    io,
    ptr::{null, null_mut},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, EndPaint, GetDC, GetDeviceCaps, LOGPIXELSX, PAINTSTRUCT, ReleaseDC,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, SetThreadDpiAwarenessContext},
            WindowsAndMessaging::*,
        },
    },
    w,
};

const CLASS: windows_sys::core::PCWSTR = w!("LegionRust.GameSchedulerPopup");
const WM_APP_SHOW: u32 = WM_APP + 1;
const TIMER_TICK: usize = 1;
const TICK_MS: u32 = 16;
const EX_STYLE: u32 = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PopupAccent {
    Boost,
    BatteryLimited,
    Restored,
}

#[derive(Debug)]
pub struct PopupNotice {
    pub title: String,
    pub headline: String,
    pub detail: String,
    pub accent: PopupAccent,
    pub duration_secs: u8,
}

/// Owns the window thread. Start and drop outside latency-sensitive code; `show` never waits.
pub struct PopupHost {
    hwnd: usize,
    pending: Mailbox,
    worker: Option<JoinHandle<()>>,
}

type Mailbox = Arc<Mutex<Option<Pending>>>;

struct Pending {
    notice: PopupNotice,
    show_if_hidden: bool,
}

impl PopupHost {
    pub fn start() -> io::Result<Self> {
        let pending = Arc::new(Mutex::new(None));
        let mailbox = pending.clone();
        let (ready, result) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("legion-popup".into())
            .spawn(move || run_window(mailbox, ready))?;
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
                    .unwrap_or_else(|| io::Error::other("popup thread did not initialize")))
            }
        }
    }

    /// Queue a notice without waiting for the window thread. Pending notices coalesce to the
    /// newest one. Returns false if the mailbox was busy or the window could not be reached.
    pub fn show(&self, notice: PopupNotice) -> bool {
        self.enqueue(notice, true)
    }

    /// Replace the content without resetting the countdown or reopening a dismissed card.
    /// If a show is still queued, fold the new content into that initial notification.
    pub fn update_if_visible(&self, notice: PopupNotice) -> bool {
        self.enqueue(notice, false)
    }

    fn enqueue(&self, mut notice: PopupNotice, mut show_if_hidden: bool) -> bool {
        let Ok(mut pending) = self.pending.try_lock() else {
            return false;
        };
        let already_posted = pending.is_some();
        if !show_if_hidden && let Some(previous) = pending.as_ref() {
            notice.duration_secs = previous.notice.duration_secs;
            show_if_hidden = previous.show_if_hidden;
        }
        *pending = Some(Pending {
            notice,
            show_if_hidden,
        });
        if already_posted {
            return true;
        }
        // Post while holding the mailbox so a failed post never leaves an orphaned notice.
        if unsafe { PostMessageW(self.hwnd as HWND, WM_APP_SHOW, 0, 0) } == 0 {
            pending.take();
            return false;
        }
        true
    }
}

impl Drop for PopupHost {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            if !worker.is_finished() {
                // A synchronous fallback also works if the posted-message queue is full.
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

struct Context {
    pending: Mailbox,
    // Window procedures can be reentered by User32. Never hold a mutable borrow over a Win32
    // call which could dispatch messages (e.g. SetWindowPos, ShowWindow or DestroyWindow).
    active: RefCell<Option<Active>>,
}

struct Active {
    card: paint::Card,
    origin: POINT,
    started: Instant,
    duration: Duration,
    last_bar: Option<paint::ProgressBar>,
}

impl Active {
    fn remaining(&self) -> f64 {
        1.0 - (self.started.elapsed().as_secs_f64() / self.duration.as_secs_f64()).min(1.0)
    }
}

fn run_window(pending: Mailbox, ready: mpsc::SyncSender<io::Result<usize>>) {
    // The popup only targets the primary monitor. Opt this thread into system DPI to avoid
    // bitmap scaling without changing DPI awareness for the tray or any other Agent thread.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE) };
    let context = Box::new(Context {
        pending,
        active: RefCell::new(None),
    });
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: CLASS,
            lpfnWndProc: Some(window_proc),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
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
            (&*context as *const Context).cast(),
        );
        let result = if hwnd.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(hwnd as usize)
        };
        let initialized = result.is_ok();
        if ready.send(result).is_ok() && initialized {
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
    // `Context` lives until after DestroyWindow returns and is used only by its owning thread.
    let data = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Context;
    if let Some(context) = unsafe { data.as_ref() } {
        match message {
            WM_APP_SHOW => {
                let notice = context
                    .pending
                    .lock()
                    .ok()
                    .and_then(|mut pending| pending.take());
                if let Some(notice) = notice
                    && let Err(error) = display(hwnd, context, notice)
                {
                    tracing::warn!(%error, "game scheduler popup unavailable");
                }
                return 0;
            }
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_LBUTTONUP | WM_RBUTTONUP => hide(hwnd, context),
            WM_TIMER if wparam == TIMER_TICK => {
                if let Some(mut active) = context.active.take()
                    && active.started.elapsed() < active.duration
                {
                    let rect = active.card.progress_rect();
                    let bar = paint::progress_bar(rect.right - rect.left, active.remaining());
                    if active.last_bar != Some(bar) {
                        let _ = paint::present(hwnd, &mut active, false);
                    }
                    if unsafe { IsWindow(hwnd) } != 0 {
                        context.active.replace(Some(active));
                    }
                    return 0;
                }
                hide(hwnd, context);
            }
            WM_PAINT => unsafe {
                let mut ps = PAINTSTRUCT::default();
                if !BeginPaint(hwnd, &mut ps).is_null() {
                    EndPaint(hwnd, &ps);
                }
            },
            WM_ERASEBKGND => return 1, // WM_PAINT covers the full invalidated area.
            WM_CLOSE => unsafe {
                DestroyWindow(hwnd);
            },
            WM_DESTROY => {
                context.active.replace(None);
                unsafe {
                    KillTimer(hwnd, TIMER_TICK);
                    PostQuitMessage(0);
                }
            }
            WM_NCDESTROY => unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return DefWindowProcW(hwnd, message, wparam, lparam);
            },
            _ => return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn display(hwnd: HWND, context: &Context, pending: Pending) -> io::Result<()> {
    if !pending.show_if_hidden {
        if let Some(mut active) = context.active.take() {
            if active.started.elapsed() < active.duration {
                active.card.update(pending.notice);
                active.last_bar = None;
                let result = paint::present(hwnd, &mut active, false);
                if unsafe { IsWindow(hwnd) } != 0 {
                    context.active.replace(Some(active));
                }
                return result;
            }
            hide(hwnd, context);
        }
        return Ok(());
    }
    let notice = pending.notice;
    let mut work = RECT::default();
    if unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let dpi = primary_dpi();
    let bounds = popup_rect(work, dpi)
        .ok_or_else(|| io::Error::other("primary monitor has no usable work area"))?;
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;
    let duration = popup_duration(notice.duration_secs);
    let card = paint::Card::new(notice, width, height, dpi);
    if unsafe { SetTimer(hwnd, TIMER_TICK, TICK_MS, None) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut active = Active {
        card,
        origin: POINT {
            x: bounds.left,
            y: bounds.top,
        },
        started: Instant::now(),
        duration,
        last_bar: None,
    };
    if let Err(error) = paint::present(hwnd, &mut active, true) {
        hide(hwnd, context);
        return Err(error);
    }
    context.active.replace(Some(active));
    unsafe {
        if SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            bounds.left,
            bounds.top,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        ) == 0
        {
            let error = io::Error::last_os_error();
            hide(hwnd, context);
            return Err(error);
        }
    }
    Ok(())
}

fn hide(hwnd: HWND, context: &Context) {
    context.active.replace(None);
    unsafe {
        KillTimer(hwnd, TIMER_TICK);
        ShowWindow(hwnd, SW_HIDE);
    }
}

fn primary_dpi() -> u32 {
    unsafe {
        let screen = GetDC(null_mut());
        if !screen.is_null() {
            let dpi = GetDeviceCaps(screen, LOGPIXELSX as i32);
            ReleaseDC(null_mut(), screen);
            if dpi > 0 {
                return dpi as u32;
            }
        }
    }
    96
}

fn popup_duration(secs: u8) -> Duration {
    Duration::from_secs(u64::from(secs.clamp(2, 15)))
}

fn px(logical: i32, dpi: u32) -> i32 {
    ((i64::from(logical)
        * i64::from(if dpi == 0 {
            96
        } else {
            dpi.min(u16::MAX.into())
        })
        + 48)
        / 96) as i32
}

fn popup_rect(work: RECT, dpi: u32) -> Option<RECT> {
    fn axis(start: i32, end: i32, ideal: i32, margin: i32) -> Option<(i32, i32)> {
        let span = end.checked_sub(start).filter(|span| *span > 0)?;
        // Preserve most of a tiny work area for the card, not empty padding.
        let margin = margin.min(span / 8);
        let size = ideal.min(span - 2 * margin);
        Some((end - margin - size, end - margin))
    }
    let margin = px(16, dpi);
    let (left, right) = axis(work.left, work.right, px(340, dpi), margin)?;
    let (top, bottom) = axis(work.top, work.bottom, px(116, dpi), margin)?;
    Some(RECT {
        left,
        top,
        right,
        bottom,
    })
}

#[cfg(test)]
mod tests;
