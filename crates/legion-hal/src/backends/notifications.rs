use std::{
    io,
    ptr::{null, null_mut},
    sync::mpsc,
    thread,
};

use legion_common::HardwareEvent;
use tokio::sync::broadcast;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

type Sender = broadcast::Sender<HardwareEvent>;

pub struct WindowNotifications {
    hwnd: usize,
    thread: Option<thread::JoinHandle<()>>,
}

impl WindowNotifications {
    pub fn start(events: Sender) -> io::Result<Self> {
        let (ready, result) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("legion-win32-notify".into())
            .spawn(move || {
                // Keep the sender at a stable address until the window is destroyed.
                let events = Box::new(events);
                let window = initialize(&events);
                let handle = window
                    .as_ref()
                    .map(|&hwnd| hwnd as usize)
                    .map_err(|error| error.raw_os_error().unwrap_or(1));
                if ready.send(handle).is_err() {
                    if let Ok(hwnd) = window {
                        unsafe { DestroyWindow(hwnd) };
                    }
                    return;
                }
                if let Ok(hwnd) = window {
                    run_loop();
                    // WM_DESTROY normally closes the window before posting WM_QUIT.
                    if unsafe { IsWindow(hwnd) } != 0 {
                        unsafe { DestroyWindow(hwnd) };
                    }
                }
            })?;
        let hwnd = result
            .recv()
            .map_err(|_| io::Error::other("Win32 notification window did not initialize"))?
            .map_err(io::Error::from_raw_os_error)?;
        Ok(Self {
            hwnd,
            thread: Some(thread),
        })
    }
}

impl Drop for WindowNotifications {
    fn drop(&mut self) {
        // Request destruction on the window's own thread.
        unsafe { PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0) };
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

fn initialize(events: &Sender) -> io::Result<HWND> {
    let class_name: Vec<_> = "LegionRust.SystemNotifications"
        .encode_utf16()
        .chain([0])
        .collect();
    // The class name and module handle are passed synchronously to Win32.
    let instance = unsafe { GetModuleHandleW(null()) };
    if instance.is_null() {
        return Err(io::Error::last_os_error());
    }
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        lpszClassName: class_name.as_ptr(),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // A hidden top-level window receives broadcasts such as WM_DISPLAYCHANGE.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            null(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            (events as *const Sender).cast(),
        )
    };
    if hwnd.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(hwnd)
}

fn run_loop() {
    let mut message = MSG::default();
    // This thread owns the window and dispatches its messages until WM_QUIT.
    unsafe {
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        // Win32 passes CREATESTRUCTW with the sender address from CreateWindowExW.
        let context = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, context.lpCreateParams as isize) };
        return 1;
    }
    if message == WM_DESTROY {
        unsafe { PostQuitMessage(0) };
        return 0;
    }
    let event = match message {
        WM_DISPLAYCHANGE => Some(HardwareEvent::DisplayChanged),
        WM_POWERBROADCAST => match wparam as u32 {
            PBT_APMSUSPEND => Some(HardwareEvent::Suspend),
            PBT_APMRESUMEAUTOMATIC => Some(HardwareEvent::Resume),
            PBT_APMPOWERSTATUSCHANGE => Some(HardwareEvent::PowerSourceChanged),
            _ => None,
        },
        _ => None,
    };
    if let Some(event) = event {
        let context = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
        // The sender remains alive for the full lifetime of the native window.
        if let Some(sender) = unsafe { (context as *const Sender).as_ref() } {
            let _ = sender.send(event);
        }
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}
