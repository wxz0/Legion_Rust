use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    io,
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::PathBuf,
    rc::Rc,
    sync::mpsc as ui_channel,
    thread,
    time::{Duration, Instant},
};

use legion_app::{ApiError, Client, IpcError, config, diagnose};
use legion_common::{
    AdvancedAction, AutomationRule, Color, GraphicsMode, PerformanceMode, PowerLimit, PowerSetting,
    Snapshot,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode, Weak};
use tokio::sync::{mpsc, oneshot, watch};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Dwm::{
        DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
    },
    UI::{
        Controls::Dialogs::{
            CommDlgExtendedError, GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT,
            OFN_PATHMUSTEXIST, OPENFILENAMEW,
        },
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{IsIconic, SIZE_MINIMIZED, WM_NCDESTROY, WM_SIZE},
    },
};

use crate::{AppWindow, Device, Page, Theme, bindings::ViewState};

enum Command {
    Mode(PerformanceMode),
    Conservation(bool),
    Advanced(AdvancedAction),
    ReloadPlugins,
    Plugin(String, bool),
    Automation(u32, Vec<AutomationRule>),
    PowerPreset(Vec<PowerSetting>),
}

enum Event {
    Snapshot(Box<Snapshot>),
    CommandFinished {
        result: Result<Box<Snapshot>, String>,
        automation: bool,
    },
    Disconnected,
}

#[derive(Clone, Copy, PartialEq)]
enum Demand {
    Dormant,
    State,
    Samples { gpu: bool },
}

pub fn run(mock: bool) -> Result<(), Box<dyn std::error::Error>> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()?;
    let window = AppWindow::new()?;
    let device = window.global::<Device>();
    device.set_theme_mode(config::theme());
    device.set_autostart(config::autostart());
    let state = Rc::new(RefCell::new(ViewState::default()));

    let client = Client::new(mock)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (commands, incoming) = mpsc::channel(1);
    let (demand, activity) = watch::channel(Demand::Samples { gpu: mock });
    let (events, updates) = ui_channel::channel();
    let (shutdown, stop) = oneshot::channel();
    let worker = thread::Builder::new()
        .name("legion-ui-ipc".into())
        .spawn(move || {
            runtime.block_on(async {
                tokio::select! {
                    () = observe(&client, &events, activity) => {},
                    () = apply_commands(&client, &events, incoming) => {},
                    _ = stop => {},
                }
            });
        })?;

    bind_commands(&window, commands, &state);
    bind_preferences(&window, &state);
    crate::editor::bind(&window, &state);
    crate::presets::bind(&window, &state);
    let close_demand = demand.clone();
    window.window().on_close_requested(move || {
        close_demand.send_replace(Demand::Dormant);
        CloseRequestResponse::HideWindow
    });
    window.show()?;
    let minimized = Rc::new(Cell::new(false));
    let mut native_events = None;

    let view = window.as_weak();
    let timer = Timer::default();
    let refresh_state = state.clone();
    let mut last_theme = None;
    let mut preference = -1;
    let mut next_theme_check = Instant::now();
    refresh_theme(&window, None);
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        let native_handle = hwnd(&window);
        // Winit may create the native window after entering its event loop.
        if native_events.is_none()
            && let Some(handle) = native_handle
        {
            native_events = NativeEvents::install(handle, demand.clone(), minimized.clone());
        }
        let active = if minimized.get()
            || native_handle.is_some_and(|handle| unsafe { IsIconic(handle) } != 0)
        {
            Demand::Dormant
        } else if device.get_page() != Page::Dashboard || device.get_paused() {
            Demand::State
        } else {
            Demand::Samples {
                gpu: mock || device.get_gpu_poll(),
            }
        };
        demand.send_if_modified(|value| {
            let changed = *value != active;
            *value = active;
            changed
        });
        let mut state = refresh_state.borrow_mut();
        for update in updates.try_iter() {
            match update {
                Event::Snapshot(snapshot) => state.update(&window, *snapshot),
                Event::CommandFinished { result, automation } => {
                    device.set_busy(false);
                    match result {
                        Ok(snapshot) => {
                            if automation && let Some(extensions) = &snapshot.extensions {
                                state.editor.accept(&window, extensions);
                                device.set_notice("规则已应用到 Agent。".into());
                            }
                            state.update(&window, *snapshot);
                        }
                        Err(error) => device.set_error(error.into()),
                    }
                }
                Event::Disconnected => {
                    device.set_connected(false);
                    device.set_writable(false);
                }
            }
        }
        state.sample(&window, matches!(active, Demand::Samples { .. }));
        let mode = device.get_theme_mode();
        if mode != preference
            || (mode == 0 && Instant::now() >= next_theme_check)
            || last_theme.is_none()
        {
            preference = mode;
            last_theme = refresh_theme(&window, last_theme);
            next_theme_check = Instant::now() + Duration::from_millis(700);
        }
    });

    let result = window.run();
    timer.stop();
    drop(timer);
    let _ = shutdown.send(());
    worker
        .join()
        .map_err(|_| io::Error::other("desktop IPC worker stopped unexpectedly"))?;
    result?;
    Ok(())
}

fn bind_commands(window: &AppWindow, queue: mpsc::Sender<Command>, state: &Rc<RefCell<ViewState>>) {
    let device = window.global::<Device>();
    let send = submitter(window, queue.clone());
    device.on_set_mode(move |index| match index {
        0 => send(Command::Mode(PerformanceMode::Quiet)),
        1 => send(Command::Mode(PerformanceMode::Balanced)),
        2 => send(Command::Mode(PerformanceMode::Performance)),
        3 => send(Command::Advanced(AdvancedAction::ActivateCustomMode)),
        _ => {}
    });
    let send = submitter(window, queue.clone());
    device.on_set_conservation(move |value| send(Command::Conservation(value)));
    let send = submitter(window, queue.clone());
    device.on_set_rapid(move |enabled| {
        send(Command::Advanced(AdvancedAction::RapidCharge { enabled }))
    });
    let send = submitter(window, queue.clone());
    device.on_set_refresh(move |value| {
        if let Ok(hz) = u32::try_from(value) {
            send(Command::Advanced(AdvancedAction::RefreshRate { hz }));
        }
    });
    let send = submitter(window, queue.clone());
    device.on_set_graphics(move |value| {
        let mode = if value == 1 {
            GraphicsMode::Discrete
        } else {
            GraphicsMode::Hybrid
        };
        send(Command::Advanced(AdvancedAction::GraphicsMode { mode }));
    });
    let send = submitter(window, queue.clone());
    device.on_set_power(move |index, watts| {
        let limit = match index {
            0 => PowerLimit::CpuPl1,
            1 => PowerLimit::CpuPl2,
            2 => PowerLimit::GpuTgp,
            _ => return,
        };
        if let Ok(watts) = u32::try_from(watts) {
            send(Command::Advanced(AdvancedAction::PowerLimit {
                limit,
                watts,
            }));
        }
    });
    let send = submitter(window, queue.clone());
    device.on_set_brightness(move |level| {
        if let Ok(level) = u8::try_from(level) {
            send(Command::Advanced(AdvancedAction::KeyboardBrightness {
                level,
            }));
        }
    });
    let send = submitter(window, queue.clone());
    let view = window.as_weak();
    device.on_set_zones(move |a, b, c, d| {
        if let [Some(a), Some(b), Some(c), Some(d)] = [a, b, c, d].map(|color| parse_color(&color))
        {
            send(Command::Advanced(AdvancedAction::KeyboardZones {
                colors: [a, b, c, d],
            }));
        } else if let Some(window) = view.upgrade() {
            window
                .global::<Device>()
                .set_error("请输入六位十六进制颜色，例如 #80C8FF。".into());
        }
    });
    let send = submitter(window, queue.clone());
    device.on_reload_plugins(move || send(Command::ReloadPlugins));
    let send = submitter(window, queue.clone());
    device.on_toggle_plugin(move |id, enabled| send(Command::Plugin(id.into(), enabled)));
    let send = submitter(window, queue.clone());
    let view = window.as_weak();
    let data = state.clone();
    device.on_apply_automation(move || match data.borrow().editor.command() {
        Ok((revision, rules)) => send(Command::Automation(revision, rules)),
        Err(error) => {
            if let Some(window) = view.upgrade() {
                window.global::<Device>().set_error(error.into());
            }
        }
    });
    let send = submitter(window, queue);
    let view = window.as_weak();
    let data = state.clone();
    device.on_apply_preset(
        move |name| match crate::presets::find(&data.borrow(), &name) {
            Ok(limits) => send(Command::PowerPreset(limits)),
            Err(error) => {
                if let Some(window) = view.upgrade() {
                    window.global::<Device>().set_error(error.into());
                }
            }
        },
    );
}

fn parse_color(input: &str) -> Option<Color> {
    let input = input.trim();
    let hex = input.strip_prefix('#').unwrap_or(input);
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let [_, red, green, blue] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some(Color { red, green, blue })
}

fn submitter(window: &AppWindow, queue: mpsc::Sender<Command>) -> impl Fn(Command) + 'static {
    let view = window.as_weak();
    move |command| {
        if let Some(window) = view.upgrade() {
            let device = window.global::<Device>();
            if device.get_connected() && !device.get_busy() && queue.try_send(command).is_ok() {
                device.set_busy(true);
                device.set_error("".into());
                device.set_notice("".into());
            }
        }
    }
}

fn bind_preferences(window: &AppWindow, state: &Rc<RefCell<ViewState>>) {
    let device = window.global::<Device>();
    let view = window.as_weak();
    device.on_toggle_pause(move || {
        if let Some(window) = view.upgrade() {
            let device = window.global::<Device>();
            device.set_paused(!device.get_paused());
        }
    });
    let view = window.as_weak();
    device.on_toggle_gpu_poll(move || {
        if let Some(window) = view.upgrade() {
            let device = window.global::<Device>();
            device.set_gpu_poll(!device.get_gpu_poll());
        }
    });
    let view = window.as_weak();
    device.on_set_theme(move |mode| {
        if let Some(window) = view.upgrade() {
            let device = window.global::<Device>();
            device.set_theme_mode(mode);
            refresh_theme(&window, None);
            if let Err(error) = config::set_theme(mode) {
                device.set_error(format!("无法保存主题设置（{error}）").into());
            }
        }
    });
    let view = window.as_weak();
    device.on_set_autostart(move |enabled| {
        if let Some(window) = view.upgrade() {
            let device = window.global::<Device>();
            match config::set_autostart(enabled) {
                Ok(()) => device.set_autostart(enabled),
                Err(error) => device.set_error(format!("无法更改自启设置（{error}）").into()),
            }
        }
    });
    let view = window.as_weak();
    device.on_open_services(move || {
        if let Err(error) = std::process::Command::new("mmc.exe")
            .arg("services.msc")
            .creation_flags(0x0800_0000)
            .spawn()
            && let Some(window) = view.upgrade()
        {
            window
                .global::<Device>()
                .set_error(format!("无法打开 Windows 服务（{error}）").into());
        }
    });
    let data = state.clone();
    let view = window.as_weak();
    device.on_export_csv(move || {
        let csv = data.borrow().csv();
        export(&view, "legion-telemetry.csv", "csv", csv.as_bytes());
    });
    let data = state.clone();
    let view = window.as_weak();
    device.on_export_report(move || {
        let bytes = data
            .borrow()
            .latest
            .as_ref()
            .map(|state| serde_json::to_vec_pretty(&diagnose::report(state)));
        match bytes {
            Some(Ok(json)) => export(&view, "legion-diagnostics.json", "json", &json),
            Some(Err(error)) => {
                if let Some(window) = view.upgrade() {
                    window
                        .global::<Device>()
                        .set_error(format!("无法生成诊断报告（{error}）").into());
                }
            }
            None => {}
        }
    });
    let data = state.clone();
    let view = window.as_weak();
    device.on_export_automation(move || {
        let content = data.borrow().editor.export();
        match content {
            Ok(toml) => export(&view, "legion-automation.toml", "toml", toml.as_bytes()),
            Err(error) => {
                if let Some(window) = view.upgrade() {
                    window.global::<Device>().set_error(error.into());
                }
            }
        }
    });
}

async fn observe(
    client: &Client,
    events: &ui_channel::Sender<Event>,
    mut activity: watch::Receiver<Demand>,
) {
    loop {
        let demand = *activity.borrow_and_update();
        tokio::select! {
            _ = activity.changed() => {}
            () = observe_while(client, events, demand) => {}
        }
    }
}

async fn observe_while(client: &Client, events: &ui_channel::Sender<Event>, demand: Demand) {
    match demand {
        Demand::Dormant => std::future::pending::<()>().await,
        Demand::State => loop {
            send_snapshot(events, client.snapshot().await);
            tokio::time::sleep(Duration::from_secs(3)).await;
        },
        Demand::Samples { gpu } => loop {
            match client.subscribe_with_gpu(gpu).await {
                Ok((snapshot, mut subscription)) => {
                    let _ = events.send(Event::Snapshot(Box::new(snapshot)));
                    while let Ok(snapshot) = subscription.next().await {
                        let _ = events.send(Event::Snapshot(Box::new(snapshot)));
                    }
                }
                Err(_) if !gpu => {
                    // Older agents do not know the passive request. Preserve controls without starting GPU polling.
                    send_snapshot(events, client.snapshot().await);
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    continue;
                }
                Err(_) => {}
            }
            let _ = events.send(Event::Disconnected);
            tokio::time::sleep(Duration::from_secs(1)).await;
        },
    }
}

fn send_snapshot<E>(events: &ui_channel::Sender<Event>, result: Result<Snapshot, E>) {
    let event = result.map_or(Event::Disconnected, |state| {
        Event::Snapshot(Box::new(state))
    });
    let _ = events.send(event);
}

async fn apply_commands(
    client: &Client,
    events: &ui_channel::Sender<Event>,
    mut queue: mpsc::Receiver<Command>,
) {
    while let Some(command) = queue.recv().await {
        let automation = matches!(command, Command::Automation(..));
        let result = match command {
            Command::Mode(mode) => client.set_performance(mode).await,
            Command::Conservation(enabled) => client.set_battery_conservation(enabled).await,
            Command::Advanced(action) => client.apply(action).await,
            Command::ReloadPlugins => client.reload_plugins().await,
            Command::Plugin(id, enabled) => client.set_plugin_enabled(id, enabled).await,
            Command::Automation(revision, rules) => {
                client.replace_automation(revision, rules).await
            }
            Command::PowerPreset(limits) => client.apply_power_preset(limits).await,
        };
        let _ = events.send(Event::CommandFinished {
            result: result.map(Box::new).map_err(command_error),
            automation,
        });
    }
}

fn command_error(error: IpcError) -> String {
    match error {
        IpcError::Api(ApiError::IncompatibleVersion) => "Agent 和界面的版本不兼容。",
        IpcError::Api(ApiError::Unsupported) => "当前设备或模式不支持此操作。",
        IpcError::Api(ApiError::AccessDenied) => "驱动拒绝访问，请检查 Agent 的运行权限。",
        IpcError::Api(ApiError::RequiresAc) => "请接通交流电源后重试。",
        IpcError::Api(ApiError::Conflict) => "联想后台服务正在控制设备，请查看设置与诊断。",
        IpcError::Api(ApiError::InvalidValue) => "请求的数值或配置超出设备允许的范围。",
        IpcError::Api(ApiError::ControlLease) => "有更高优先级的操作正在使用此功能。",
        IpcError::Api(ApiError::Backend) => "设备操作失败，请查看 Agent 日志。",
        IpcError::Api(ApiError::AutomationChanged) => {
            "规则已在其他窗口更改，请放弃当前草稿后重试。"
        }
        IpcError::Timeout => "等待 Agent 响应超时。",
        IpcError::UnexpectedResponse => "Agent 返回了无法识别的响应。",
        IpcError::Io(error) => return format!("无法连接 Agent（{error}）"),
    }
    .into()
}

fn hwnd(window: &AppWindow) -> Option<HWND> {
    let handle = window.window().window_handle();
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as HWND),
        _ => None,
    }
}

struct NativeEvents {
    handle: HWND,
    _event_data: Box<NativeEventData>,
}

struct NativeEventData {
    demand: watch::Sender<Demand>,
    minimized: Rc<Cell<bool>>,
}

impl NativeEvents {
    fn install(
        handle: HWND,
        demand: watch::Sender<Demand>,
        minimized: Rc<Cell<bool>>,
    ) -> Option<Self> {
        let data = Box::new(NativeEventData { demand, minimized });
        let address = (&*data as *const NativeEventData) as usize;
        // The subclass runs on Slint's window thread and borrows these fields until removal.
        let installed = unsafe { SetWindowSubclass(handle, Some(window_event), 1, address) };
        (installed != 0).then_some(Self {
            handle,
            _event_data: data,
        })
    }
}

impl Drop for NativeEvents {
    fn drop(&mut self) {
        // Unregister before releasing the callback data. A destroyed HWND was already unregistered.
        unsafe { RemoveWindowSubclass(self.handle, Some(window_event), 1) };
    }
}

unsafe extern "system" fn window_event(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    if message == WM_SIZE {
        // The reference remains valid for the lifetime of the installed subclass.
        let data = unsafe { &*(data as *const NativeEventData) };
        let minimized = wparam == SIZE_MINIMIZED as usize;
        data.minimized.set(minimized);
        if minimized {
            data.demand.send_replace(Demand::Dormant);
        }
    }
    if message == WM_NCDESTROY {
        unsafe { RemoveWindowSubclass(hwnd, Some(window_event), id) };
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

fn refresh_theme(window: &AppWindow, applied: Option<bool>) -> Option<bool> {
    let dark = match window.global::<Device>().get_theme_mode() {
        1 => false,
        2 => true,
        _ => config::system_dark(),
    };
    window.global::<Theme>().set_is_dark(dark);
    if applied == Some(dark) {
        return applied;
    }
    let handle = hwnd(window)?;
    let dark_mode = i32::from(dark);
    let caption: u32 = if dark { 0x00211b18 } else { 0x00efecea };
    let text: u32 = if dark { 0x00f6f4f3 } else { 0x00271811 };
    // The HWND belongs to this component. The three attributes take one 32-bit value each.
    unsafe {
        DwmSetWindowAttribute(
            handle,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&raw const dark_mode).cast(),
            4,
        );
        DwmSetWindowAttribute(
            handle,
            DWMWA_CAPTION_COLOR as u32,
            (&raw const caption).cast(),
            4,
        );
        DwmSetWindowAttribute(handle, DWMWA_TEXT_COLOR as u32, (&raw const text).cast(), 4);
    }
    Some(dark)
}

fn export(view: &Weak<AppWindow>, default_name: &str, extension: &str, bytes: &[u8]) {
    let Some(window) = view.upgrade() else { return };
    let device = window.global::<Device>();
    match save_path(hwnd(&window), default_name, extension) {
        Ok(Some(path)) => match std::fs::write(path, bytes) {
            Ok(()) => device.set_notice("文件已导出。".into()),
            Err(error) => device.set_error(format!("无法写入文件（{error}）").into()),
        },
        Ok(None) => {}
        Err(error) => device.set_error(format!("无法打开保存窗口（{error}）").into()),
    }
}

fn save_path(owner: Option<HWND>, name: &str, extension: &str) -> io::Result<Option<PathBuf>> {
    let mut file = vec![0u16; 4096];
    for (slot, unit) in file.iter_mut().zip(name.encode_utf16()) {
        *slot = unit;
    }
    let suffix: Vec<_> = extension.encode_utf16().chain([0]).collect();
    let filter: Vec<_> = format!(
        "{} (*.{extension})\0*.{extension}\0\0",
        extension.to_uppercase()
    )
    .encode_utf16()
    .collect();
    let mut options = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner.unwrap_or_default(),
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        lpstrFile: file.as_mut_ptr(),
        nMaxFile: file.len() as u32,
        lpstrDefExt: suffix.as_ptr(),
        Flags: OFN_NOCHANGEDIR | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    // The save dialog borrows buffers for this synchronous call.
    if unsafe { GetSaveFileNameW(&mut options) } != 0 {
        let length = file
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(file.len());
        return Ok(Some(PathBuf::from(OsString::from_wide(&file[..length]))));
    }
    let error = unsafe { CommDlgExtendedError() };
    if error == 0 {
        Ok(None)
    } else {
        Err(io::Error::other(format!("Win32 dialog {error:#x}")))
    }
}
