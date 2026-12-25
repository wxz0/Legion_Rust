use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    io,
    os::windows::{
        ffi::OsStringExt,
        io::{FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::PathBuf,
    rc::{Rc, Weak as RcWeak},
    sync::mpsc as ui_channel,
    thread,
    time::{Duration, Instant},
};

use legion_app::{ApiError, Client, IpcError, config, control_version_mismatch, diagnose};
use legion_common::plugin_ui::UiActionValue;
use legion_common::{
    AdvancedAction, AlwaysOnUsbMode, AutomationRule, Color, GraphicsMode, InstantBootMode,
    PerformanceMode, SHOW_DASHBOARD_MESSAGE, Snapshot,
};
use legion_hal::backends::{app_data, autostart};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{CloseRequestResponse, ComponentHandle, Model, Timer, TimerMode, Weak};
use tokio::sync::{mpsc, oneshot, watch};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Dwm::{
        DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
    },
    System::Threading::CreateMutexW,
    UI::{
        Controls::Dialogs::{
            CommDlgExtendedError, GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT,
            OFN_PATHMUSTEXIST, OPENFILENAMEW,
        },
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            EnumWindows, GetPropW, IsIconic, PostMessageW, RegisterWindowMessageW, RemovePropW,
            SIZE_MINIMIZED, SW_RESTORE, SetForegroundWindow, SetPropW, ShowWindowAsync,
            WM_NCDESTROY, WM_SIZE,
        },
    },
};

use crate::{
    AppWindow, Device, Page, Theme,
    bindings::{ViewState, show_dashboard, show_game_status},
    game_scheduler_editor::{self as game, Request as GameRequest, Response as GameResponse},
    overlay_editor::{self as overlay, Request as OverlayRequest, Response as OverlayResponse},
};

enum Command {
    Mode(PerformanceMode),
    Conservation(bool),
    Advanced(AdvancedAction),
    ReloadPlugins,
    Plugin(String, bool),
    PluginUiAction {
        plugin_id: String,
        view_id: String,
        control_id: String,
        value: UiActionValue,
    },
    Automation(u32, Vec<AutomationRule>),
    Game(GameRequest),
    Overlay(OverlayRequest),
    /// Agent-owned power profiles. Saving never switches modes.
    PowerProfile(ProfileRequest),
    RefreshHost,
    StopConflict(legion_common::ConflictSuite),
    StopAllConflicts(Vec<legion_common::ConflictSuite>),
    AgentAutostart(bool),
    ManageLenovoStartup(bool),
}

enum Event {
    Snapshot(Box<Snapshot>),
    CommandFinished {
        result: Result<Box<Snapshot>, String>,
        automation: bool,
    },
    GameFinished(Result<GameResponse, IpcError>),
    OverlayFinished(Result<OverlayResponse, IpcError>),
    Disconnected,
    AgentStartup(String),
}

const VISUAL_BUSY_DELAY: Duration = Duration::from_millis(180);

#[derive(Default)]
struct CommandGate {
    in_flight: Cell<bool>,
    seq: Cell<u64>,
}

impl CommandGate {
    fn is_busy(&self) -> bool {
        self.in_flight.get()
    }

    fn start(self: &Rc<Self>, window: &AppWindow) {
        self.in_flight.set(true);
        let seq = self.seq.get().wrapping_add(1);
        self.seq.set(seq);
        let gate = Rc::downgrade(self);
        let view = window.as_weak();
        Timer::single_shot(VISUAL_BUSY_DELAY, move || {
            if let (Some(gate), Some(window)) = (gate.upgrade(), view.upgrade())
                && gate.in_flight.get()
                && gate.seq.get() == seq
            {
                window.global::<Device>().set_busy(true);
            }
        });
    }

    fn finish(&self, device: &Device) {
        self.in_flight.set(false);
        self.seq.set(self.seq.get().wrapping_add(1));
        device.set_power_pending(false);
        if device.get_busy() {
            device.set_busy(false);
        }
    }
}

thread_local! {
    static ACTIVE_DRAIN: RefCell<Option<RcWeak<dyn Fn()>>> = const { RefCell::new(None) };
}

fn send_event(events: &ui_channel::Sender<Event>, event: Event) {
    if events.send(event).is_ok() {
        let _ = slint::invoke_from_event_loop(|| {
            ACTIVE_DRAIN.with(|active| {
                let drain = active.borrow().as_ref().and_then(RcWeak::upgrade);
                if let Some(drain) = drain {
                    drain();
                }
            });
        });
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Demand {
    Dormant,
    GpuOc,
    State,
    Game,
    Overlay,
    Dashboard,
    Gpu,
    Passive,
    Settings,
}

fn page_demand(page: Page, game_tab: bool, overlay_detail: bool) -> Demand {
    match page {
        Page::Dashboard => Demand::Dashboard,
        Page::Gpu => Demand::Gpu,
        Page::Automation if game_tab && overlay_detail => Demand::Overlay,
        Page::Automation if game_tab => Demand::Game,
        Page::Battery | Page::Keyboard => Demand::Passive,
        Page::Settings => Demand::Settings,
        _ => Demand::State,
    }
}

pub fn run(mock: bool) -> Result<(), Box<dyn std::error::Error>> {
    run_with_settings(mock, false)
}

fn new_window() -> Result<AppWindow, Box<dyn std::error::Error>> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()?;
    let window = AppWindow::new()?;
    let device = window.global::<Device>();
    device.set_theme_mode(config::theme());
    device.set_app_version(env!("CARGO_PKG_VERSION").into());
    show_dashboard(&device, Default::default());
    Ok(window)
}

pub fn run_update_preview() -> Result<(), Box<dyn std::error::Error>> {
    let Some(_instance) = acquire_instance()? else {
        activate_existing();
        return Ok(());
    };
    let window = new_window()?;
    crate::release_controls::bind_update_preview(&window)?;
    refresh_theme(&window, None);
    window.run()?;
    Ok(())
}

pub fn run_plugin_update_preview() -> Result<(), Box<dyn std::error::Error>> {
    let Some(_instance) = acquire_instance()? else {
        activate_existing();
        return Ok(());
    };
    let window = new_window()?;
    crate::release_controls::bind_plugin_update_preview(&window)?;
    let view = window.as_weak();
    window.global::<Device>().on_set_theme(move |mode| {
        if let Some(window) = view.upgrade() {
            window.global::<Device>().set_theme_mode(mode);
            refresh_theme(&window, None);
        }
    });
    refresh_theme(&window, None);
    window.run()?;
    Ok(())
}

pub fn run_with_settings(mock: bool, settings: bool) -> Result<(), Box<dyn std::error::Error>> {
    let Some(_instance) = acquire_instance()? else {
        activate_existing();
        return Ok(());
    };
    let window = new_window()?;
    let device = window.global::<Device>();
    device.set_autostart(config::autostart());
    device.set_auto_check_update(config::auto_check_update());
    device.set_auto_check_plugin_update(config::auto_check_plugin_update());
    if settings {
        device.set_page(Page::Settings);
    }
    let state = Rc::new(RefCell::new(ViewState::default()));

    let client = Client::for_desktop(mock)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (commands, incoming) = mpsc::channel(1);
    let (demand, activity) = watch::channel(Demand::Dormant);
    let (events, updates) = ui_channel::channel();
    let (shutdown, stop) = oneshot::channel();
    let worker = thread::Builder::new()
        .name("legion-ui-ipc".into())
        .spawn(move || {
            runtime.block_on(async {
                tokio::select! {
                    () = observe(&client, &events, activity) => {},
                    () = apply_commands(&client, &events, incoming) => {},
                    () = start_installed_agent(&client, &events, mock) => unreachable!(),
                    _ = stop => {},
                }
            });
        })?;

    let game_commands = commands.clone();
    game::bind(&window, &state, move |request| {
        game_commands.try_send(Command::Game(request)).is_ok()
    });
    let game_reads = commands.clone();
    let overlay_commands = commands.clone();
    overlay::bind(&window, &state, move |request| {
        overlay_commands.try_send(Command::Overlay(request)).is_ok()
    });
    let overlay_reads = commands.clone();
    let command_gate = Rc::new(CommandGate::default());
    bind_commands(&window, commands, &state, &command_gate);
    bind_preferences(&window, &state);
    crate::editor::bind(&window, &state);
    let releases = crate::release_controls::bind(&window, mock);
    releases.schedule_startup_check(&window);
    let close_demand = demand.clone();
    window.window().on_close_requested(move || {
        close_demand.send_replace(Demand::Dormant);
        // Let the backend handle the close event before ending its message loop.
        slint::Timer::single_shot(Duration::ZERO, || {
            slint::quit_event_loop().ok();
        });
        CloseRequestResponse::HideWindow
    });
    window.show()?;
    let minimized = Rc::new(Cell::new(false));
    let mut native_events = None;

    let restore_settings_on_disconnect = Rc::new(Cell::new(settings));
    let drain_events: Rc<dyn Fn()> = {
        let view = window.as_weak();
        let refresh_state = state.clone();
        let gate = command_gate.clone();
        let restore_settings = restore_settings_on_disconnect.clone();
        Rc::new(move || {
            let Some(window) = view.upgrade() else { return };
            let Ok(mut state) = refresh_state.try_borrow_mut() else {
                return;
            };
            let device = window.global::<Device>();
            for update in updates.try_iter() {
                match update {
                    Event::Snapshot(snapshot) => {
                        if !device.get_agent_startup_notice().is_empty() {
                            device.set_agent_startup_notice("".into());
                        }
                        let mismatch = control_version_mismatch(&snapshot);
                        let warning = if mismatch {
                            format!(
                                "界面 {} 与后台 {} 版本不一致，控制已停用。请修复安装并重启。",
                                env!("CARGO_PKG_VERSION"),
                                snapshot.agent_version.as_deref().unwrap_or("版本未知")
                            )
                        } else {
                            String::new()
                        };
                        if device.get_agent_version_warning() != warning.as_str() {
                            device.set_agent_version_warning(warning.into());
                        }
                        state.update(&window, *snapshot);
                    }
                    Event::CommandFinished { result, automation } => {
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
                        gate.finish(&device);
                    }
                    Event::GameFinished(result) => {
                        let ViewState {
                            game_editor,
                            latest,
                            ..
                        } = &mut *state;
                        if let Some(snapshot) = game_editor.finish(
                            &device,
                            latest
                                .as_ref()
                                .and_then(|state| state.advanced.custom_power.as_ref()),
                            result,
                        ) {
                            state.update(&window, *snapshot);
                        }
                    }
                    Event::OverlayFinished(result) => {
                        if let Some(snapshot) = state.overlay_editor.finish(&device, result) {
                            state.update(&window, *snapshot);
                        }
                    }
                    Event::Disconnected => {
                        gate.finish(&device);
                        crate::bindings::reset_power_drafts(&device);
                        state.game_editor.disconnect();
                        state.overlay_editor.observe(&device, None);
                        show_game_status(&device, None);
                        crate::bindings::clear_plugin_ui(&device);
                        if device.get_connected() {
                            show_dashboard(&device, Default::default());
                            if restore_settings.get() {
                                device.set_page(Page::Settings);
                            }
                        }
                        device.set_connected(false);
                        device.set_writable(false);
                        device.set_agent_version_warning("".into());
                    }
                    Event::AgentStartup(notice) if !device.get_connected() => {
                        device.set_agent_startup_notice(notice.into());
                    }
                    Event::AgentStartup(_) => {}
                }
            }
        })
    };
    ACTIVE_DRAIN.with(|active| {
        *active.borrow_mut() = Some(Rc::downgrade(&drain_events));
    });

    let view = window.as_weak();
    let timer = Timer::default();
    let refresh_state = state.clone();
    let drain_on_tick = drain_events.clone();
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
        if native_events
            .as_ref()
            .is_some_and(|events| events.event_data.dashboard_requested.replace(false))
        {
            device.set_page(Page::Dashboard);
            restore_settings_on_disconnect.set(false);
        }
        let active = if minimized.get()
            || native_handle.is_some_and(|handle| unsafe { IsIconic(handle) } != 0)
        {
            Demand::Dormant
        } else if device.get_page() == Page::Performance
            && device.get_performance_tab() == 2
            && device.get_gpu_oc_supported()
        {
            Demand::GpuOc
        } else {
            page_demand(
                device.get_page(),
                device.get_game_tab(),
                device.get_overlay_detail(),
            )
        };
        releases.poll(&window);
        demand.send_if_modified(|value| {
            let changed = *value != active;
            *value = active;
            changed
        });
        drain_on_tick();
        if let Ok(mut state) = refresh_state.try_borrow_mut() {
            if releases.take_rescan_request() {
                state.game_editor.queue_discovery(&device);
            }
            game::refresh(&mut state, &device, active == Demand::Game, |request| {
                game_reads.try_send(Command::Game(request)).is_ok()
            });
            overlay::refresh(&mut state, &device, active == Demand::Overlay, |request| {
                overlay_reads.try_send(Command::Overlay(request)).is_ok()
            });
        }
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
    ACTIVE_DRAIN.with(|active| {
        *active.borrow_mut() = None;
    });
    drop(drain_events);
    timer.stop();
    drop(timer);
    let _ = shutdown.send(());
    worker
        .join()
        .map_err(|_| io::Error::other("desktop IPC worker stopped unexpectedly"))?;
    result?;
    Ok(())
}

async fn start_installed_agent(client: &Client, events: &ui_channel::Sender<Event>, mock: bool) {
    if !mock && is_installed_ui() {
        let connected = tokio::time::timeout(Duration::from_millis(400), client.snapshot()).await;
        if !matches!(connected, Ok(Ok(_))) {
            let post = |notice: &str| {
                send_event(events, Event::AgentStartup(notice.into()));
            };
            post("正在启动后台 Agent…");
            let launch = async {
                match tokio::task::spawn_blocking(|| autostart::demand_start(true)).await {
                    Ok(Ok(autostart::DemandStart::Requested)) => {}
                    _ => return Err("无法使用后台启动任务。请修复安装后重试。"),
                }
                loop {
                    let result =
                        tokio::time::timeout(Duration::from_millis(500), client.snapshot()).await;
                    if let Ok(Ok(snapshot)) = result {
                        send_event(events, Event::Snapshot(Box::new(snapshot)));
                        return Ok(());
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            };
            match tokio::time::timeout(Duration::from_secs(10), launch).await {
                Ok(Ok(())) => {}
                Ok(Err(message)) => post(message),
                Err(_) => post("后台 Agent 启动超时。请修复安装后重试。"),
            }
        }
    }
    // The IPC worker stays active for its other futures until the UI closes.
    std::future::pending().await
}

fn is_installed_ui() -> bool {
    let Ok(running) = std::env::current_exe() else {
        return false;
    };
    app_data::install_agent().is_ok_and(|agent| {
        running
            .as_os_str()
            .eq_ignore_ascii_case(agent.with_file_name("LegionUI.exe").as_os_str())
    })
}

const WINDOW_PROPERTY: windows_sys::core::PCWSTR = windows_sys::w!("LegionRust.PrimaryUI");

fn acquire_instance() -> io::Result<Option<OwnedHandle>> {
    let name = windows_sys::w!(r"Local\LegionRust.UI");
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name) };
    let error = unsafe { GetLastError() };
    if handle.is_null() {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    Ok((error != ERROR_ALREADY_EXISTS).then_some(handle))
}

fn dashboard_message() -> u32 {
    let name: Vec<_> = SHOW_DASHBOARD_MESSAGE.encode_utf16().chain([0]).collect();
    unsafe { RegisterWindowMessageW(name.as_ptr()) }
}

fn activate_existing() {
    unsafe extern "system" fn find(hwnd: HWND, data: LPARAM) -> i32 {
        if unsafe { GetPropW(hwnd, WINDOW_PROPERTY) }.is_null() {
            return 1;
        }
        unsafe { *(data as *mut HWND) = hwnd };
        0
    }
    let wait = Instant::now() + Duration::from_secs(3);
    let message = dashboard_message();
    if message == 0 {
        return;
    }
    loop {
        let mut hwnd: HWND = std::ptr::null_mut();
        unsafe { EnumWindows(Some(find), (&raw mut hwnd) as LPARAM) };
        if !hwnd.is_null() && unsafe { PostMessageW(hwnd, message, 0, 0) } != 0 {
            unsafe {
                if IsIconic(hwnd) != 0 {
                    ShowWindowAsync(hwnd, SW_RESTORE);
                }
                SetForegroundWindow(hwnd);
            }
            return;
        }
        if Instant::now() >= wait {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn bind_commands(
    window: &AppWindow,
    queue: mpsc::Sender<Command>,
    state: &Rc<RefCell<ViewState>>,
    gate: &Rc<CommandGate>,
) {
    let device = window.global::<Device>();
    let submitter = |window: &AppWindow, queue: mpsc::Sender<Command>| {
        submitter_with_gate(window.as_weak(), queue, gate.clone())
    };
    let send = submitter(window, queue.clone());
    device.on_set_mode(move |index| match index {
        0 => send(Command::Mode(PerformanceMode::Quiet)),
        1 => send(Command::Mode(PerformanceMode::Balanced)),
        2 => send(Command::Mode(PerformanceMode::Performance)),
        3 => send(Command::Advanced(AdvancedAction::ActivateCustomMode)),
        _ => {}
    });
    let send = submitter(window, queue.clone());
    device.on_set_cpu_oc(move |enabled| {
        send(Command::Advanced(AdvancedAction::SetCpuOverclock {
            enabled,
        }))
    });
    let send = submitter(window, queue.clone());
    device.on_apply_cpu_oc_param(move |tune_id, value| {
        if let Ok(value) = u32::try_from(value) {
            // Slint int is signed. The ID is opaque and may use all 32 bits.
            let tune_id = u32::from_ne_bytes(tune_id.to_ne_bytes());
            send(Command::Advanced(AdvancedAction::SetCpuOcParam {
                tune_id,
                value,
            }));
        }
    });
    let send = submitter(window, queue.clone());
    device.on_apply_cpu_oc_defaults(move || {
        send(Command::Advanced(AdvancedAction::ApplyCpuOcDefaults))
    });
    let send = submitter(window, queue.clone());
    device.on_reset_cpu_oc(move || send(Command::Advanced(AdvancedAction::ResetCpuOverclock)));
    let send = submitter(window, queue.clone());
    device.on_set_gpu_oc(move |enabled| {
        send(Command::Advanced(AdvancedAction::SetGpuOverclock {
            enabled,
        }))
    });
    let send = submitter(window, queue.clone());
    device.on_apply_gpu_oc(move |core_mhz, mem_mhz| {
        send(Command::Advanced(AdvancedAction::SetGpuOcOffsets {
            core_mhz,
            mem_mhz,
        }))
    });
    let send = submitter(window, queue.clone());
    device.on_apply_gpu_oc_defaults(move || {
        send(Command::Advanced(AdvancedAction::ApplyGpuOcDefaults))
    });
    let send = submitter(window, queue.clone());
    device.on_reset_gpu_oc(move || send(Command::Advanced(AdvancedAction::ResetGpuOverclock)));
    let send = submitter(window, queue.clone());
    device.on_set_conservation(move |value| send(Command::Conservation(value)));
    let send = submitter(window, queue.clone());
    device.on_set_rapid(move |enabled| {
        send(Command::Advanced(AdvancedAction::RapidCharge { enabled }))
    });
    let send = submitter(window, queue.clone());
    device.on_set_always_on_usb(move |value| {
        let mode = match value {
            0 => AlwaysOnUsbMode::Off,
            1 => AlwaysOnUsbMode::OnWhenSleeping,
            2 => AlwaysOnUsbMode::OnAlways,
            _ => return,
        };
        send(Command::Advanced(AdvancedAction::AlwaysOnUsb { mode }));
    });
    let send = submitter(window, queue.clone());
    device.on_set_night_charge(move |enabled| {
        send(Command::Advanced(AdvancedAction::BatteryNightCharge {
            enabled,
        }));
    });
    let send = submitter(window, queue.clone());
    device.on_set_flip_to_start(move |enabled| {
        send(Command::Advanced(AdvancedAction::FlipToStart { enabled }));
    });
    let send = submitter(window, queue.clone());
    device.on_set_instant_boot(move |value| {
        let mode = match value {
            0 => InstantBootMode::Off,
            1 => InstantBootMode::AcAdapter,
            2 => InstantBootMode::UsbPowerDelivery,
            3 => InstantBootMode::AcAdapterAndUsbPowerDelivery,
            _ => return,
        };
        send(Command::Advanced(AdvancedAction::InstantBoot { mode }));
    });
    let send = submitter(window, queue.clone());
    device
        .on_set_logo(move |enabled| send(Command::Advanced(AdvancedAction::LogoLight { enabled })));
    let send = submitter(window, queue.clone());
    device
        .on_set_fn_lock(move |enabled| send(Command::Advanced(AdvancedAction::FnLock { enabled })));
    let send = submitter(window, queue.clone());
    device.on_set_win_key_lock(move |enabled| {
        send(Command::Advanced(AdvancedAction::WinKeyLock { enabled }))
    });
    let send = submitter(window, queue.clone());
    device.on_set_touchpad_lock(move |enabled| {
        send(Command::Advanced(AdvancedAction::TouchpadLock { enabled }))
    });
    let send = submitter(window, queue.clone());
    device.on_set_refresh(move |value| {
        if let Ok(hz) = u32::try_from(value) {
            send(Command::Advanced(AdvancedAction::RefreshRate { hz }));
        }
    });
    let send = submitter(window, queue.clone());
    device.on_set_hdr(move |enabled| send(Command::Advanced(AdvancedAction::Hdr { enabled })));
    let send = submitter(window, queue.clone());
    device.on_set_overdrive(move |enabled| {
        send(Command::Advanced(AdvancedAction::Overdrive { enabled }))
    });
    let send = submitter(window, queue.clone());
    device.on_restart_gpu(move || send(Command::Advanced(AdvancedAction::RestartDiscreteGpu)));
    let send = submitter(window, queue.clone());
    let view = window.as_weak();
    device.on_set_screen_level(move |index| {
        if let Some(window) = view.upgrade()
            && let Ok(index) = usize::try_from(index)
            && let Some(percent) = window
                .global::<Device>()
                .get_screen_levels()
                .row_data(index)
            && let Ok(percent) = u8::try_from(percent)
        {
            send(Command::Advanced(AdvancedAction::ScreenBrightness {
                percent,
            }));
        }
    });
    let send = submitter(window, queue.clone());
    device.on_set_graphics(move |value| {
        let mode = match value {
            0 => GraphicsMode::Hybrid,
            1 => GraphicsMode::Discrete,
            2 => GraphicsMode::HybridIGpuOnly,
            3 => GraphicsMode::HybridAuto,
            _ => return,
        };
        send(Command::Advanced(AdvancedAction::GraphicsMode { mode }));
    });
    let view = window.as_weak();
    device.on_power_draft(move |id, value| {
        if let Some(window) = view.upgrade() {
            crate::bindings::set_power_draft(&window.global::<Device>(), id, value);
        }
    });
    bind_power_profiles(window, &queue, state, gate);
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
    let view = window.as_weak();
    let data = state.clone();
    device.on_select_plugin_view(move |plugin_id, view_id| {
        if let Some(window) = view.upgrade() {
            data.borrow()
                .open_plugin_view(&window, &plugin_id, &view_id);
        }
    });
    let send = submitter(window, queue.clone());
    device.on_plugin_ui_toggle(move |plugin_id, view_id, control_id, value| {
        send(Command::PluginUiAction {
            plugin_id: plugin_id.into(),
            view_id: view_id.into(),
            control_id: control_id.into(),
            value: UiActionValue::Bool(value),
        });
    });
    let send = submitter(window, queue.clone());
    device.on_plugin_ui_select(move |plugin_id, view_id, control_id, value| {
        send(Command::PluginUiAction {
            plugin_id: plugin_id.into(),
            view_id: view_id.into(),
            control_id: control_id.into(),
            value: UiActionValue::String(value.into()),
        });
    });
    let send = submitter(window, queue.clone());
    device.on_plugin_ui_slider(move |plugin_id, view_id, control_id, value| {
        send(Command::PluginUiAction {
            plugin_id: plugin_id.into(),
            view_id: view_id.into(),
            control_id: control_id.into(),
            value: UiActionValue::Int(value),
        });
    });
    let send = submitter(window, queue.clone());
    device.on_plugin_ui_button(move |plugin_id, view_id, control_id| {
        send(Command::PluginUiAction {
            plugin_id: plugin_id.into(),
            view_id: view_id.into(),
            control_id: control_id.into(),
            value: UiActionValue::Trigger,
        });
    });
    let send = submitter(window, queue.clone());
    device.on_plugin_ui_input(move |plugin_id, view_id, control_id, value| {
        send(Command::PluginUiAction {
            plugin_id: plugin_id.into(),
            view_id: view_id.into(),
            control_id: control_id.into(),
            value: UiActionValue::String(value.into()),
        });
    });
    let send = Rc::new(submitter(window, queue.clone()));
    let view = window.as_weak();
    device.on_plugin_ui_directory_add(move |plugin_id, view_id, control_id| {
        let view = view.clone();
        let plugin_id: String = plugin_id.into();
        let view_id: String = view_id.into();
        let control_id: String = control_id.into();
        let send = Rc::clone(&send);
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(window) = view.upgrade()
                && let Some(path) = crate::release_controls::pick_directory(&window)
            {
                send(Command::PluginUiAction {
                    plugin_id,
                    view_id,
                    control_id,
                    value: UiActionValue::DirectoryAdd(path),
                });
            }
        });
    });
    let send = submitter(window, queue.clone());
    device.on_plugin_ui_directory_toggle(move |plugin_id, view_id, control_id, path, enabled| {
        send(Command::PluginUiAction {
            plugin_id: plugin_id.into(),
            view_id: view_id.into(),
            control_id: control_id.into(),
            value: UiActionValue::DirectoryToggle {
                path: path.into(),
                enabled,
            },
        });
    });
    let send = submitter(window, queue.clone());
    device.on_plugin_ui_directory_remove(move |plugin_id, view_id, control_id, path| {
        send(Command::PluginUiAction {
            plugin_id: plugin_id.into(),
            view_id: view_id.into(),
            control_id: control_id.into(),
            value: UiActionValue::DirectoryRemove(path.into()),
        });
    });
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
    let send = submitter(window, queue.clone());
    device.on_refresh_host_settings(move || send(Command::RefreshHost));
    let send = submitter(window, queue.clone());
    device.on_manage_lenovo_startup(move |pause| send(Command::ManageLenovoStartup(pause)));
    let send = submitter(window, queue.clone());
    device.on_stop_conflict_suite(move |id| {
        if let Ok(index) = usize::try_from(id)
            && let Some(&suite) = legion_common::ConflictSuite::ALL.get(index)
        {
            send(Command::StopConflict(suite));
        }
    });
    let send = submitter(window, queue.clone());
    let view = window.as_weak();
    device.on_stop_all_conflicts(move || {
        let Some(window) = view.upgrade() else { return };
        let suites: Vec<_> = window
            .global::<Device>()
            .get_conflict_suites()
            .iter()
            .filter(|row| row.can_stop)
            .filter_map(|row| {
                usize::try_from(row.id)
                    .ok()
                    .and_then(|index| legion_common::ConflictSuite::ALL.get(index).copied())
            })
            .collect();
        if !suites.is_empty() {
            send(Command::StopAllConflicts(suites));
        }
    });
    let send = submitter(window, queue.clone());
    device.on_set_agent_autostart(move |enabled| send(Command::AgentAutostart(enabled)));
}

pub(crate) enum ProfileRequest {
    Save {
        id: Option<String>,
        name: String,
        changes: legion_common::ProfileChanges,
    },
    Delete(String),
    SetActive(String),
    LinkPowerPlans(bool),
}

/// Re-renders the edited profile's fan chart and power plan after a local change.
fn refresh_profile_extras(device: &Device, data: &mut ViewState) {
    let ViewState {
        latest,
        power_edit,
        profile_draft,
        ..
    } = data;
    let Some(snapshot) = latest.as_ref() else {
        return;
    };
    let profile = snapshot
        .extensions
        .as_ref()
        .and_then(|ext| ext.power_profiles.as_ref())
        .and_then(|profiles| {
            power_edit
                .as_deref()
                .and_then(|id| profiles.find(id))
                .or_else(|| profiles.active_profile())
        });
    crate::bindings::render_profile_extras(device, snapshot, profile, profile_draft);
    crate::bindings::refresh_power_dirty(device);
}

/// The fan currently shown for the edited profile (draft or saved).
fn edited_fan(data: &ViewState) -> legion_common::ProfileFan {
    data.profile_draft
        .fan
        .or_else(|| edited_profile(data).map(|profile| profile.fan))
        .unwrap_or_default()
}

fn profile_at(state: &ViewState, index: i32) -> Option<legion_common::PowerProfile> {
    let profiles = state
        .latest
        .as_ref()?
        .extensions
        .as_ref()?
        .power_profiles
        .as_ref()?;
    profiles.profiles.get(usize::try_from(index).ok()?).cloned()
}

fn edited_profile(state: &ViewState) -> Option<legion_common::PowerProfile> {
    let profiles = state
        .latest
        .as_ref()?
        .extensions
        .as_ref()?
        .power_profiles
        .as_ref()?;
    let id = state.power_edit.as_deref()?;
    profiles.find(id).cloned()
}

/// Checks a profile name before it is sent; the Agent validates it again.
fn profile_name_error(state: &ViewState, name: &str, own: Option<&str>) -> Option<&'static str> {
    let name = name.trim();
    if !legion_common::is_valid_profile_name(name) {
        return Some("配置名称需为 1 到 32 个字，且不能包含控制字符。");
    }
    let profiles = state
        .latest
        .as_ref()
        .and_then(|snapshot| snapshot.extensions.as_ref())
        .and_then(|ext| ext.power_profiles.as_ref())?;
    profiles
        .profiles
        .iter()
        .any(|profile| Some(profile.id.as_str()) != own && profile.name.eq_ignore_ascii_case(name))
        .then_some("已有同名配置。")
}

fn bind_power_profiles(
    window: &AppWindow,
    queue: &mpsc::Sender<Command>,
    state: &Rc<RefCell<ViewState>>,
    gate: &Rc<CommandGate>,
) {
    let submitter = |window: &AppWindow, queue: mpsc::Sender<Command>| {
        submitter_with_gate(window.as_weak(), queue, gate.clone())
    };
    let device = window.global::<Device>();
    let view = window.as_weak();
    let data = state.clone();
    device.on_power_select_edit(move |index| {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        if !device.get_power_editable() || device.get_power_dirty_count() > 0 {
            return;
        }
        let mut data = data.borrow_mut();
        let Some(profile) = profile_at(&data, index) else {
            return;
        };
        data.power_edit = Some(profile.id);
        let ViewState {
            latest,
            power_edit,
            power_select_name,
            profile_draft,
            ..
        } = &mut *data;
        if let Some(snapshot) = latest.as_ref() {
            crate::bindings::render_power(
                &device,
                snapshot,
                power_edit,
                power_select_name,
                profile_draft,
            );
        }
    });
    let view = window.as_weak();
    let data = state.clone();
    device.on_reset_power_drafts(move || {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        if device.get_power_pending() || device.get_busy() {
            return;
        }
        let mut data = data.borrow_mut();
        data.profile_draft.fan = None;
        data.profile_draft.plan = None;
        refresh_profile_extras(&device, &mut data);
        crate::bindings::reset_power_drafts(&device);
    });
    let view = window.as_weak();
    let data = state.clone();
    device.on_fan_set_mode(move |index| {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        if !device.get_power_editable() {
            return;
        }
        let mut data = data.borrow_mut();
        let current = edited_fan(&data);
        let fan = match index {
            0 => legion_common::ProfileFan::FirmwareDefault,
            2 => legion_common::ProfileFan::FullSpeed,
            _ => match current {
                table @ legion_common::ProfileFan::Table { .. } => table,
                _ => legion_common::ProfileFan::Table {
                    levels: legion_common::DEFAULT_FAN_TABLE,
                },
            },
        };
        data.profile_draft.fan = Some(fan);
        refresh_profile_extras(&device, &mut data);
    });
    // Both keyboard steps and drags edit one point and keep the curve non-decreasing.
    let change_level = {
        let data = state.clone();
        let view = window.as_weak();
        move |index: i32, target: &dyn Fn(i32, &[i32]) -> i32| {
            let Some(window) = view.upgrade() else { return };
            let device = window.global::<Device>();
            let Ok(point) = usize::try_from(index) else {
                return;
            };
            if !device.get_power_editable() || point >= 10 {
                return;
            }
            let mut data = data.borrow_mut();
            let legion_common::ProfileFan::Table { mut levels } = edited_fan(&data) else {
                return;
            };
            let percents = device.get_fan_percents().iter().collect::<Vec<_>>();
            let level = target(i32::from(levels[point]), &percents);
            crate::bindings::set_fan_level(&mut levels, point, level);
            let shown = levels[point];
            let percent = percents.get(usize::from(shown) - 1).copied().unwrap_or(0);
            let temp = device.get_fan_temps().row_data(point).unwrap_or_default();
            data.profile_draft.hint = format!("{temp} → {percent}%");
            data.profile_draft.fan = Some(legion_common::ProfileFan::Table { levels });
            refresh_profile_extras(&device, &mut data);
        }
    };
    let step = change_level.clone();
    device.on_fan_step(move |index, delta| step(index, &|level, _| level + delta));
    let drag = change_level;
    device.on_fan_drag(move |index, percent| {
        drag(index, &|_, percents| {
            crate::bindings::nearest_level(percents, percent)
        })
    });
    let view = window.as_weak();
    let data = state.clone();
    device.on_fan_drag_end(move || {
        let Some(window) = view.upgrade() else { return };
        let mut data = data.borrow_mut();
        data.profile_draft.hint.clear();
        refresh_profile_extras(&window.global::<Device>(), &mut data);
    });
    let view = window.as_weak();
    let data = state.clone();
    device.on_fan_select_sensor(move |index| {
        let Some(window) = view.upgrade() else { return };
        let mut data = data.borrow_mut();
        data.profile_draft.sensor = usize::try_from(index).unwrap_or(0);
        refresh_profile_extras(&window.global::<Device>(), &mut data);
    });
    let view = window.as_weak();
    let data = state.clone();
    device.on_power_plan_select(move |index| {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        if !device.get_power_editable() {
            return;
        }
        let mut data = data.borrow_mut();
        let Some(snapshot) = data.latest.as_ref() else {
            return;
        };
        let current = data
            .profile_draft
            .plan
            .or_else(|| edited_profile(&data).map(|profile| profile.power_plan))
            .unwrap_or_default();
        let options = crate::bindings::plan_options(snapshot, current);
        if let Some(&plan) = usize::try_from(index).ok().and_then(|i| options.get(i)) {
            data.profile_draft.plan = Some(plan);
            refresh_profile_extras(&device, &mut data);
        }
    });
    let send = submitter(window, queue.clone());
    let view = window.as_weak();
    device.on_set_link_power_plans(move |enabled| {
        if view.upgrade().is_some() {
            send(Command::PowerProfile(ProfileRequest::LinkPowerPlans(
                enabled,
            )));
        }
    });
    let send = submitter(window, queue.clone());
    let view = window.as_weak();
    let data = state.clone();
    device.on_power_set_active(move |index| {
        let Some(window) = view.upgrade() else { return };
        if !window.global::<Device>().get_power_profiles_ready() {
            return;
        }
        if let Some(profile) = profile_at(&data.borrow(), index) {
            send(Command::PowerProfile(ProfileRequest::SetActive(profile.id)));
        }
    });
    let send = submitter(window, queue.clone());
    let view = window.as_weak();
    let data = state.clone();
    device.on_power_profile_new(move |name| {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        if !device.get_power_profiles_ready() {
            return;
        }
        let name = name.trim().to_owned();
        if let Some(error) = profile_name_error(&data.borrow(), &name, None) {
            device.set_error(error.into());
            return;
        }
        // New profiles start from the firmware's Extreme-mode values.
        data.borrow_mut().power_select_name = Some(name.clone());
        send(Command::PowerProfile(ProfileRequest::Save {
            id: None,
            name,
            changes: legion_common::ProfileChanges::default(),
        }));
    });
    let send = submitter(window, queue.clone());
    let view = window.as_weak();
    let data = state.clone();
    device.on_power_profile_rename(move |name| {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        if !device.get_power_profiles_ready() {
            return;
        }
        let data = data.borrow();
        let Some(profile) = edited_profile(&data) else {
            return;
        };
        let name = name.trim().to_owned();
        if name == profile.name {
            return;
        }
        if let Some(error) = profile_name_error(&data, &name, Some(&profile.id)) {
            device.set_error(error.into());
            return;
        }
        send(Command::PowerProfile(ProfileRequest::Save {
            id: Some(profile.id),
            name,
            changes: legion_common::ProfileChanges::default(),
        }));
    });
    let send = submitter(window, queue.clone());
    let view = window.as_weak();
    let data = state.clone();
    device.on_power_profile_delete(move || {
        let Some(window) = view.upgrade() else { return };
        if !window.global::<Device>().get_power_profiles_ready() {
            return;
        }
        if let Some(profile) = edited_profile(&data.borrow())
            .filter(|profile| profile.id != legion_common::DEFAULT_POWER_PROFILE_ID)
        {
            send(Command::PowerProfile(ProfileRequest::Delete(profile.id)));
        }
    });
    let send = submitter(window, queue.clone());
    let view = window.as_weak();
    let data = state.clone();
    device.on_apply_power_drafts(move || {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        if !device.get_power_editable()
            || (device.get_power_dirty_count() == 0 && device.get_power_adjusted_count() == 0)
        {
            return;
        }
        let data = data.borrow();
        let Some(profile) = edited_profile(&data) else {
            return;
        };
        // Every shown value is stored, so the profile no longer depends on the seed values.
        // The Agent writes it at once only when it is active and Custom mode is on.
        send(Command::PowerProfile(ProfileRequest::Save {
            id: Some(profile.id.clone()),
            name: profile.name.clone(),
            changes: legion_common::ProfileChanges {
                limits: Some(crate::bindings::power_values(&device)),
                fan: Some(data.profile_draft.fan.unwrap_or(profile.fan)),
                power_plan: Some(data.profile_draft.plan.unwrap_or(profile.power_plan)),
            },
        }));
    });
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

fn submitter_with_gate(
    view: Weak<AppWindow>,
    queue: mpsc::Sender<Command>,
    gate: Rc<CommandGate>,
) -> impl Fn(Command) + 'static {
    move |command| {
        if let Some(window) = view.upgrade() {
            let device = window.global::<Device>();
            let power_pending = matches!(
                &command,
                Command::PowerProfile(_)
                    | Command::Mode(_)
                    | Command::Advanced(AdvancedAction::ActivateCustomMode)
            );
            if device.get_connected()
                && !gate.is_busy()
                && !device.get_busy()
                && queue.try_send(command).is_ok()
            {
                if power_pending {
                    device.set_power_pending(true);
                }
                gate.start(&window);
                if !device.get_error().is_empty() {
                    device.set_error("".into());
                }
                if !device.get_notice().is_empty() {
                    device.set_notice("".into());
                }
            }
        }
    }
}

fn bind_preferences(window: &AppWindow, state: &Rc<RefCell<ViewState>>) {
    let device = window.global::<Device>();
    let view = window.as_weak();
    device.on_set_auto_check_update(move |enabled| {
        if let Some(window) = view.upgrade() {
            let device = window.global::<Device>();
            match config::set_auto_check_update(enabled) {
                Ok(()) => device.set_auto_check_update(enabled),
                Err(error) => {
                    device.set_error(format!("无法保存自动检查更新设置（{error}）。").into())
                }
            }
        }
    });
    let view = window.as_weak();
    device.on_set_auto_check_plugin_update(move |enabled| {
        if let Some(window) = view.upgrade() {
            let device = window.global::<Device>();
            match config::set_auto_check_plugin_update(enabled) {
                Ok(()) => device.set_auto_check_plugin_update(enabled),
                Err(error) => {
                    device.set_error(format!("无法保存自动检查插件更新设置（{error}）。").into())
                }
            }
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
        Demand::GpuOc => {
            // Probe once on entry. Recheck a sleeping adapter at low frequency,
            // using the same cached snapshots as other pages while awake.
            let mut probe = true;
            loop {
                let result = if probe {
                    client.refresh_gpu_oc().await
                } else {
                    client.snapshot().await
                };
                probe = result.as_ref().map_or(true, |s| {
                    s.advanced.gpu_oc.as_ref().is_some_and(|gpu| {
                        gpu.asleep || (gpu.ac_fit && gpu.mode_allowed && gpu.effective.is_none())
                    })
                });
                send_snapshot(events, result);
                tokio::time::sleep(Duration::from_secs(if probe { 8 } else { 3 })).await;
            }
        }
        Demand::Settings => loop {
            // Ask the live host only if it advertises the new optional settings block.
            // Older v1 Agents still link normally and simply don't expose the new controls.
            let result = match client.snapshot().await {
                Ok(state)
                    if state
                        .extensions
                        .as_ref()
                        .is_some_and(|ext| ext.host_settings.is_some()) =>
                {
                    client.refresh_host_settings().await.or(Ok(state))
                }
                state => state,
            };
            send_snapshot(events, result);
            tokio::time::sleep(Duration::from_secs(8)).await;
        },
        Demand::State | Demand::Game | Demand::Overlay => loop {
            send_snapshot(events, client.snapshot().await);
            tokio::time::sleep(Duration::from_secs(if demand == Demand::Game {
                1
            } else {
                3
            }))
            .await;
        },
        Demand::Dashboard | Demand::Gpu | Demand::Passive => loop {
            let result = match demand {
                Demand::Dashboard => client.subscribe_with_options(true, false).await,
                Demand::Gpu => client.subscribe_with_options(true, true).await,
                _ => client.subscribe_with_gpu(false).await,
            };
            match result {
                Ok((snapshot, mut subscription)) => {
                    send_event(events, Event::Snapshot(Box::new(snapshot)));
                    while let Ok(snapshot) = subscription.next().await {
                        send_event(events, Event::Snapshot(Box::new(snapshot)));
                    }
                }
                Err(_) if demand == Demand::Passive => {
                    send_snapshot(events, client.snapshot().await);
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    continue;
                }
                Err(_) => {}
            }
            send_event(events, Event::Disconnected);
            tokio::time::sleep(Duration::from_secs(1)).await;
        },
    }
}

fn send_snapshot<E>(events: &ui_channel::Sender<Event>, result: Result<Snapshot, E>) {
    let event = result.map_or(Event::Disconnected, |state| {
        Event::Snapshot(Box::new(state))
    });
    send_event(events, event);
}

async fn apply_commands(
    client: &Client,
    events: &ui_channel::Sender<Event>,
    mut queue: mpsc::Receiver<Command>,
) {
    while let Some(command) = queue.recv().await {
        let command = match command {
            Command::Game(request) => {
                send_event(
                    events,
                    Event::GameFinished(game::run(client, request).await),
                );
                continue;
            }
            Command::Overlay(request) => {
                send_event(
                    events,
                    Event::OverlayFinished(overlay::run(client, request).await),
                );
                continue;
            }
            command => command,
        };
        let automation = matches!(command, Command::Automation(..));
        let result = match command {
            Command::Game(_) | Command::Overlay(_) => unreachable!(),
            Command::Mode(mode) => client.set_performance(mode).await,
            Command::Conservation(enabled) => client.set_battery_conservation(enabled).await,
            Command::Advanced(action) => client.apply(action).await,
            Command::ReloadPlugins => client.reload_plugins().await,
            Command::Plugin(id, enabled) => client.set_plugin_enabled(id, enabled).await,
            Command::PluginUiAction {
                plugin_id,
                view_id,
                control_id,
                value,
            } => {
                client
                    .plugin_ui_action(plugin_id, view_id, control_id, value)
                    .await
            }
            Command::Automation(revision, rules) => {
                client.replace_automation(revision, rules).await
            }
            Command::PowerProfile(request) => match request {
                ProfileRequest::Save { id, name, changes } => {
                    client.save_power_profile(id, name, changes).await
                }
                ProfileRequest::LinkPowerPlans(enabled) => {
                    client.set_link_power_plans(enabled).await
                }
                ProfileRequest::Delete(id) => client.delete_power_profile(id).await,
                ProfileRequest::SetActive(id) => client.set_active_power_profile(id).await,
            },
            Command::RefreshHost => client.refresh_host_settings().await,
            Command::StopConflict(suite) => client.manage_conflict_suite(suite, true).await,
            Command::StopAllConflicts(suites) => {
                let mut latest = None;
                let mut failure = None;
                for suite in suites {
                    match client.manage_conflict_suite(suite, true).await {
                        Ok(snapshot) => latest = Some(snapshot),
                        Err(error) => {
                            failure = Some(error);
                            break;
                        }
                    }
                }
                match (failure, latest) {
                    (Some(error), _) => Err(error),
                    (None, Some(snapshot)) => Ok(snapshot),
                    (None, None) => client.refresh_host_settings().await,
                }
            }
            Command::AgentAutostart(enabled) => client.set_agent_autostart(enabled).await,
            Command::ManageLenovoStartup(pause) => client.manage_lenovo_startup(pause).await,
        };
        send_event(
            events,
            Event::CommandFinished {
                result: result.map(Box::new).map_err(command_error),
                automation,
            },
        );
    }
}

pub(crate) fn command_error(error: IpcError) -> String {
    match error {
        IpcError::Api(ApiError::IncompatibleVersion) => "Agent 和界面的版本不兼容。",
        IpcError::Api(ApiError::Unsupported) => "当前设备或模式不支持此操作。",
        IpcError::Api(ApiError::AccessDenied) => "驱动拒绝访问，请检查 Agent 的运行权限。",
        IpcError::Api(ApiError::RequiresAc) => "请接通交流电源后重试。",
        IpcError::Api(ApiError::Conflict) => "联想官方软件正在运行，请前往「设置」关闭。",
        IpcError::Api(ApiError::InvalidValue) => "请求的数值或配置超出设备允许的范围。",
        IpcError::Api(ApiError::ControlLease) => "有更高优先级的操作正在使用此功能。",
        IpcError::Api(ApiError::Backend) => "设备操作失败，请查看 Agent 日志。",
        IpcError::Api(ApiError::NoActiveGame) => "未检测到运行中的游戏，未执行内存清理。",
        IpcError::Api(ApiError::AutomationChanged) => "规则已在其他窗口更改，请撤销修改后重试。",
        IpcError::Api(ApiError::OverlayChanged) => "悬浮监控配置已在其他窗口更改。",
        IpcError::Api(ApiError::PluginSettingsChanged) => "插件授权已在其他窗口更改，请重新读取。",
        IpcError::Api(ApiError::PluginFingerprintMismatch) => {
            "本地插件文件与批准的 SHA-256 指纹不匹配。"
        }
        IpcError::Timeout => "等待 Agent 响应超时。",
        IpcError::UnexpectedResponse => "Agent 返回了无法识别的响应。",
        IpcError::Io(error) => return format!("无法连接 Agent（{error}）"),
    }
    .into()
}

pub(crate) fn hwnd(window: &AppWindow) -> Option<HWND> {
    let handle = window.window().window_handle();
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as HWND),
        _ => None,
    }
}

struct NativeEvents {
    handle: HWND,
    event_data: Box<NativeEventData>,
}

struct NativeEventData {
    demand: watch::Sender<Demand>,
    minimized: Rc<Cell<bool>>,
    show_dashboard_message: u32,
    dashboard_requested: Cell<bool>,
}

impl NativeEvents {
    fn install(
        handle: HWND,
        demand: watch::Sender<Demand>,
        minimized: Rc<Cell<bool>>,
    ) -> Option<Self> {
        let data = Box::new(NativeEventData {
            demand,
            minimized,
            show_dashboard_message: dashboard_message(),
            dashboard_requested: Cell::new(false),
        });
        let address = (&*data as *const NativeEventData) as usize;
        // The subclass runs on Slint's window thread and borrows these fields until removal.
        let installed = unsafe { SetWindowSubclass(handle, Some(window_event), 1, address) };
        if installed == 0 {
            return None;
        }
        let marker = std::ptr::dangling_mut::<core::ffi::c_void>();
        unsafe { SetPropW(handle, WINDOW_PROPERTY, marker) };
        Some(Self {
            handle,
            event_data: data,
        })
    }
}

impl Drop for NativeEvents {
    fn drop(&mut self) {
        // Unregister before releasing the callback data. A destroyed HWND was already unregistered.
        unsafe {
            RemovePropW(self.handle, WINDOW_PROPERTY);
            RemoveWindowSubclass(self.handle, Some(window_event), 1);
        }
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
    // The reference remains valid for the lifetime of the installed subclass.
    let events = unsafe { &*(data as *const NativeEventData) };
    if events.show_dashboard_message != 0 && message == events.show_dashboard_message {
        events.dashboard_requested.set(true);
        return 0;
    }
    if message == WM_SIZE {
        let minimized = wparam == SIZE_MINIMIZED as usize;
        events.minimized.set(minimized);
        if minimized {
            events.demand.send_replace(Demand::Dormant);
        }
    }
    if message == WM_NCDESTROY {
        unsafe {
            RemovePropW(hwnd, WINDOW_PROPERTY);
            RemoveWindowSubclass(hwnd, Some(window_event), id);
        }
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

#[cfg(all(test, debug_assertions))]
mod power_ui_tests {
    use super::*;
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    use legion_common::{PowerLimit, PowerSetting};
    use legion_hal::{Hardware, MockHardware};

    fn with_profiles(mut snapshot: Snapshot, profiles: legion_common::PowerProfiles) -> Snapshot {
        snapshot
            .extensions
            .get_or_insert_with(Default::default)
            .power_profiles = Some(profiles);
        snapshot
    }

    fn saved(command: Command) -> (Option<String>, String, Option<Vec<PowerSetting>>) {
        match command {
            Command::PowerProfile(ProfileRequest::Save { id, name, changes }) => {
                (id, name, changes.limits)
            }
            _ => panic!("expected a power profile save"),
        }
    }

    #[tokio::test]
    async fn sliders_edit_the_active_profile_and_lock_until_readback() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        window
            .window()
            .set_size(slint::PhysicalSize::new(1020, 2400));
        window.show().unwrap();
        let device = window.global::<Device>();
        let state = Rc::new(RefCell::new(ViewState::default()));
        let gate = Rc::new(CommandGate::default());
        let (send, mut receive) = mpsc::channel(1);
        bind_commands(&window, send, &state, &gate);
        let mut hardware = MockHardware::default();
        hardware
            .apply_advanced(AdvancedAction::ActivateCustomMode)
            .await
            .unwrap();
        let mut visible = hardware.snapshot();
        let power = visible.advanced.custom_power.as_mut().unwrap();
        power.limits.retain(|entry| {
            matches!(
                entry.limit,
                PowerLimit::CpuPl1 | PowerLimit::CpuPl2 | PowerLimit::GpuBoost
            )
        });
        power.limits[0].max_watts = 73;
        let mut profiles = legion_common::PowerProfiles::default();
        let visible = with_profiles(visible, profiles.clone());
        state.borrow_mut().update(&window, visible.clone());
        device.set_page(Page::Performance);
        assert!(device.get_power_editable() && device.get_power_profiles_ready());
        assert!(device.get_power_applies_now());
        // An empty profile shows the Extreme-mode seeds, snapped to the firmware steps.
        let watts = |index| device.get_limits().row_data(index).unwrap().watts;
        assert_eq!((watts(0), watts(1), watts(2)), (65, 115, 15));

        let slider = |label| {
            ElementHandle::find_by_accessible_label(&window, label)
                .find(|el| el.accessible_role() == Some(AccessibleRole::Slider))
                .unwrap()
        };
        assert_eq!(
            slider("持续功耗上限").accessible_value_maximum(),
            Some(70.0)
        );
        slider("持续功耗上限").set_accessible_value("52");
        slider("短时加速功耗上限").set_accessible_value("97");
        slider("动态加速功耗").set_accessible_value("0.8");
        assert_eq!(device.get_power_dirty_count(), 3);
        assert!(!device.get_power_profiles_ready());
        assert!(receive.try_recv().is_err());

        let expected = vec![
            PowerSetting {
                limit: PowerLimit::CpuPl1,
                watts: 50,
            },
            PowerSetting {
                limit: PowerLimit::CpuPl2,
                watts: 95,
            },
            PowerSetting {
                limit: PowerLimit::GpuBoost,
                watts: 5,
            },
        ];
        let mut save = || {
            ElementHandle::find_by_accessible_label(&window, "保存并应用")
                .find(|el| el.accessible_role() == Some(AccessibleRole::Button))
                .unwrap()
                .invoke_accessible_default_action();
            let (id, name, limits) = saved(receive.try_recv().unwrap());
            assert_eq!(id.as_deref(), Some(legion_common::DEFAULT_POWER_PROFILE_ID));
            assert_eq!(name, legion_common::DEFAULT_POWER_PROFILE_NAME);
            assert_eq!(limits.as_ref(), Some(&expected));
            assert!(gate.is_busy() && device.get_power_pending());
            assert!(!device.get_power_editable() && !device.get_busy());
        };
        save();
        device.invoke_power_draft(0, 70);
        device.invoke_reset_power_drafts();
        device.invoke_apply_power_drafts();
        assert_eq!(crate::bindings::power_drafts(&device), expected);
        // A failed command releases the lock but keeps the unsent changes for a retry.
        gate.finish(&device);
        assert!(device.get_power_editable());
        save();
        profiles.profiles[0].limits = expected.clone();
        state
            .borrow_mut()
            .update(&window, with_profiles(visible, profiles));
        gate.finish(&device);
        assert_eq!(device.get_power_dirty_count(), 0);
        assert!(device.get_power_profiles_ready());
        assert_eq!(device.get_limits().row_data(0).unwrap().watts, 50);
        assert!(receive.try_recv().is_err());
    }

    #[test]
    fn fan_curve_and_power_plan_are_saved_with_the_profile() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        let state = Rc::new(RefCell::new(ViewState::default()));
        let gate = Rc::new(CommandGate::default());
        let (send, mut receive) = mpsc::channel(1);
        bind_commands(&window, send, &state, &gate);
        let mut snapshot = MockHardware::default().snapshot();
        snapshot
            .extensions
            .get_or_insert_with(Default::default)
            .power_plans = vec![
            legion_common::PowerPlan::Quiet,
            legion_common::PowerPlan::Performance,
        ];
        let snapshot = with_profiles(snapshot, legion_common::PowerProfiles::default());
        state.borrow_mut().update(&window, snapshot);
        device.set_page(Page::Performance);
        assert!(device.get_fan_supported());
        assert_eq!(device.get_fan_mode(), 0);
        // "不切换" + the two installed plans; the default profile uses the Performance plan.
        assert_eq!(
            device.get_power_plan_options().iter().collect::<Vec<_>>(),
            ["不切换", "安静模式", "野兽模式"]
        );
        assert_eq!(device.get_power_plan_index(), 2);

        device.invoke_fan_set_mode(1);
        device.invoke_fan_step(4, 3);
        assert_eq!(
            device.get_fan_levels().iter().collect::<Vec<_>>(),
            [1, 2, 3, 4, 8, 8, 8, 8, 9, 10]
        );
        assert!(device.get_fan_hint().ends_with('%'));
        device.invoke_fan_drag_end();
        assert!(device.get_fan_hint().is_empty());
        device.invoke_power_plan_select(1);
        assert_eq!(device.get_power_dirty_count(), 2);
        assert!(!device.get_power_profiles_ready());

        device.invoke_apply_power_drafts();
        let Command::PowerProfile(ProfileRequest::Save { changes, .. }) =
            receive.try_recv().unwrap()
        else {
            panic!("expected a profile save");
        };
        assert_eq!(
            changes.fan,
            Some(legion_common::ProfileFan::Table {
                levels: [1, 2, 3, 4, 8, 8, 8, 8, 9, 10]
            })
        );
        assert_eq!(changes.power_plan, Some(legion_common::PowerPlan::Quiet));
        assert!(changes.limits.is_some());
        gate.finish(&device);
        device.invoke_reset_power_drafts();
        assert_eq!(device.get_power_dirty_count(), 0);
        assert_eq!(device.get_fan_mode(), 0);
        assert_eq!(device.get_power_plan_index(), 2);

        device.invoke_set_link_power_plans(false);
        assert!(matches!(
            receive.try_recv().unwrap(),
            Command::PowerProfile(ProfileRequest::LinkPowerPlans(false))
        ));
    }

    #[test]
    fn saving_outside_custom_mode_never_switches_modes_and_profiles_are_managed() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        let state = Rc::new(RefCell::new(ViewState::default()));
        let gate = Rc::new(CommandGate::default());
        let (send, mut receive) = mpsc::channel(1);
        bind_commands(&window, send, &state, &gate);
        let hardware = MockHardware::default().snapshot();
        assert!(!hardware.advanced.custom_power.as_ref().unwrap().active);
        let mut profiles = legion_common::PowerProfiles::default();
        profiles.profiles.push(legion_common::PowerProfile {
            id: "profile-1".into(),
            name: "静音".into(),
            limits: vec![PowerSetting {
                limit: PowerLimit::CpuPl1,
                watts: 30,
            }],
            ..Default::default()
        });
        state
            .borrow_mut()
            .update(&window, with_profiles(hardware.clone(), profiles.clone()));
        device.set_page(Page::Performance);
        assert_ne!(device.get_mode(), 3);
        assert!(!device.get_power_applies_now());
        assert_eq!(
            device.get_power_profile_names().iter().collect::<Vec<_>>(),
            ["默认配置", "静音"]
        );
        assert!(device.get_power_edit_is_default());

        // Editing another profile shows its stored values; nothing is sent.
        device.invoke_power_select_edit(1);
        assert_eq!(device.get_power_edit_index(), 1);
        assert!(!device.get_power_editing_active());
        assert_eq!(device.get_limits().row_data(0).unwrap().watts, 30);
        assert!(receive.try_recv().is_err());

        device.invoke_power_draft(device.get_limits().row_data(0).unwrap().id, 35);
        device.invoke_apply_power_drafts();
        let (id, _, limits) = saved(receive.try_recv().unwrap());
        assert_eq!(id.as_deref(), Some("profile-1"));
        let limits = limits.unwrap();
        assert_eq!(
            limits.len(),
            hardware
                .advanced
                .custom_power
                .as_ref()
                .unwrap()
                .limits
                .len()
        );
        assert_eq!(limits[0].watts, 35);
        gate.finish(&device);
        device.invoke_reset_power_drafts();

        device.invoke_power_set_active(1);
        assert!(matches!(
            receive.try_recv().unwrap(),
            Command::PowerProfile(ProfileRequest::SetActive(id)) if id == "profile-1"
        ));
        gate.finish(&device);
        device.invoke_power_profile_new("静音".into());
        assert!(
            receive.try_recv().is_err(),
            "duplicate names are refused locally"
        );
        device.invoke_power_profile_new(" 游戏 ".into());
        let (id, name, limits) = saved(receive.try_recv().unwrap());
        assert_eq!((id, name.as_str(), limits), (None, "游戏", None));
        gate.finish(&device);
        profiles.profiles.push(legion_common::PowerProfile {
            id: "profile-2".into(),
            name: "游戏".into(),
            ..Default::default()
        });
        state
            .borrow_mut()
            .update(&window, with_profiles(hardware, profiles));
        assert_eq!(
            device.get_power_edit_index(),
            2,
            "a new profile opens for editing"
        );
        device.invoke_power_profile_delete();
        assert!(matches!(
            receive.try_recv().unwrap(),
            Command::PowerProfile(ProfileRequest::Delete(id)) if id == "profile-2"
        ));
    }
}
#[cfg(all(test, debug_assertions))]
mod battery_subscription_tests {
    use super::*;

    #[test]
    fn overlay_settings_uses_snapshot_only_demand() {
        assert!(page_demand(Page::Automation, true, true) == Demand::Overlay);
        assert!(page_demand(Page::Automation, true, false) == Demand::Game);
        assert!(page_demand(Page::Automation, false, true) == Demand::State);
        assert!(page_demand(Page::PluginView, false, false) == Demand::State);
        assert!(page_demand(Page::Dashboard, true, true) == Demand::Dashboard);
        assert!(page_demand(Page::Gpu, false, false) == Demand::Gpu);
    }

    #[tokio::test]
    #[ignore = "82WM acceptance: requires an isolated, elevated real Agent with no dashboard clients"]
    async fn real_battery_page_streams_without_gpu_telemetry() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        device.set_page(Page::Battery);
        let client = Client::new(false).unwrap();
        let (events, updates) = ui_channel::channel();
        let mut view = ViewState::default();
        tokio::select! {
            () = observe_while(&client, &events, page_demand(device.get_page(), false, false)) => {
                panic!("battery observation exited early");
            }
            () = async {
                let mut ticks = 0;
                while ticks < 12 {
                    if let Ok(Event::Snapshot(snapshot)) = updates.try_recv() {
                        assert!(!snapshot.mock);
                        assert!(snapshot.telemetry.gpu_celsius.is_none());
                        assert!(snapshot.telemetry.gpu_percent.is_none());
                        assert!(snapshot.telemetry.gpu_mhz.is_none());
                        assert!(snapshot.advanced.discrete_gpu.is_none());
                        let battery = snapshot.advanced.battery_health.as_ref().unwrap();
                        println!("battery page: {:.1} °C; GPU fields absent", f64::from(battery.temp_deci_c.unwrap()) / 10.0);
                        view.update(&window, *snapshot);
                        assert!(device.get_battery_visible());
                        assert_eq!(device.get_page(), Page::Battery);
                        ticks += 1;
                    }
                    tokio::time::sleep(Duration::from_millis(75)).await;
                }
            } => {}
            () = tokio::time::sleep(Duration::from_secs(25)) => panic!("battery stream timed out"),
        }
    }
}
