use std::{
    cell::{Cell, RefCell},
    io,
    rc::{Rc, Weak as RcWeak},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use legion_app::{Client, LocalPluginAction, config};
use legion_common::{
    game_scheduler::GameSchedulerPhase,
    plugin_discovery::{CustomDirectory, LocalPlugins, ScanResult, Settings, Source},
};
use legion_hal::backends::app_data;
use legion_trust::Version;
use legion_update::{Catalog, Downloads, PreparedInstaller, Update};
use slint::{ComponentHandle, Model, Weak};
use tokio::sync::oneshot;
use windows::Win32::{
    Foundation::HWND,
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    },
    UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
        SIGDN_FILESYSPATH,
    },
};
use windows_sys::{
    Win32::UI::{
        Shell::ShellExecuteW,
        WindowsAndMessaging::{
            IDYES, MB_APPLMODAL, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_YESNO,
            MessageBoxW, SW_SHOWNORMAL,
        },
    },
    w,
};

use crate::{
    AppWindow, Device, InstalledPluginRow, LibraryDirectory, LibraryPath, LibrarySource,
    LocalPluginRow, Page, RegistryRow, ReleaseAction,
    bindings::{model, sync_model},
    game_scheduler_editor::status,
    window::hwnd,
};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const SCANNER: &str = "game-library-scanner";
const PERMISSION: &str = "game_discovery_read";
const HOST_VERSION: u32 = legion_plugin_sdk::HOST_VERSION as u32;
const RELEASE: usize = 0;
const REGISTRY: usize = 1;
const SCAN: usize = 2;
const LOCAL: usize = 3;

type SettingsEdit = Box<dyn FnOnce(&mut Settings) + Send>;
type Result = std::result::Result<Output, String>;

enum Job {
    Check { silent: bool },
    Download(Box<Update>),
    Launch(Arc<Mutex<PreparedInstaller>>),
    Catalog,
    Install(Arc<Catalog>, String),
    SetInstalledEnabled(String, bool),
    Uninstall(String),
    Settings(String, Option<SettingsEdit>),
    Scan,
    Local(LocalPluginAction),
}

enum Output {
    Update(Option<Update>),
    Prepared(PreparedInstaller),
    Launched,
    Catalog(Catalog),
    Installed {
        id: String,
        settings: Settings,
        local: LocalPlugins,
    },
    Settings {
        id: String,
        settings: Settings,
    },
    Uninstalled {
        id: String,
        settings: Settings,
        local: LocalPlugins,
    },
    Scan(ScanResult),
    Local(LocalPlugins),
}

enum WorkerEvent {
    Progress(usize, usize),
    Finished(usize, Box<Result>),
}

impl Job {
    async fn run(self, mock: bool, on_progress: impl FnMut(usize, usize)) -> Result {
        let work = async {
            Ok::<_, Box<dyn std::error::Error>>(match self {
                Self::Check { .. } => {
                    Output::Update(Downloads::new()?.check_update(APP_VERSION).await?)
                }
                Self::Download(update) => {
                    let bytes = Downloads::new()?
                        .download_installer_with_progress(&update, APP_VERSION, on_progress)
                        .await?;
                    Output::Prepared(legion_update::stage_installer(
                        &app_data::product_data()?,
                        *update,
                        &bytes,
                    )?)
                }
                Self::Launch(installer) => {
                    if mock {
                        return Err(io::Error::other("模拟模式下不能安装更新。").into());
                    }
                    let snapshot = Client::for_desktop(false)?.snapshot().await?;
                    let game = status(&snapshot)
                        .ok_or_else(|| io::Error::other("无法确认游戏调度状态。"))?;
                    if !game.active_games.is_empty()
                        || matches!(
                            game.phase,
                            GameSchedulerPhase::Active | GameSchedulerPhase::RestorePending { .. }
                        )
                    {
                        return Err(io::Error::other(
                            "请退出正在调度的游戏并等待系统恢复后再安装。",
                        )
                        .into());
                    }
                    installer
                        .lock()
                        .map_err(|_| io::Error::other("无法访问已下载的安装包。"))?
                        .try_launch(APP_VERSION)?;
                    Output::Launched
                }
                Self::Catalog => Output::Catalog(Downloads::new()?.plugin_catalog().await?),
                Self::Install(catalog, id) => {
                    if mock {
                        return Err(io::Error::other("模拟模式下不能安装线上插件。").into());
                    }
                    let client = Client::for_desktop(false)?;
                    let package = Downloads::new()?
                        .download_plugin(&catalog, &id, HOST_VERSION, APP_VERSION)
                        .await?;
                    let version = package.manifest().version.clone();
                    let current = client.plugin_discovery_settings(id.clone()).await?;
                    let settings = if current.version.as_deref() == Some(&version) {
                        current
                    } else {
                        legion_update::install_plugin(&app_data::product_data()?, &package)?;
                        client.plugin_install_local(id.clone(), version).await?
                    };
                    let local = client.local_plugins(LocalPluginAction::Status).await?;
                    Output::Installed {
                        id,
                        settings,
                        local,
                    }
                }
                Self::SetInstalledEnabled(id, enabled) => {
                    let client = Client::for_desktop(mock)?;
                    let local = client.set_installed_plugin_enabled(id, enabled).await?;
                    Output::Local(local)
                }
                Self::Uninstall(id) => {
                    let client = Client::for_desktop(mock)?;
                    let settings = client.plugin_uninstall(id.clone()).await?;
                    let local = client.local_plugins(LocalPluginAction::Status).await?;
                    Output::Uninstalled {
                        id,
                        settings,
                        local,
                    }
                }
                Self::Settings(id, edit) => {
                    let client = Client::for_desktop(mock)?;
                    let mut settings = client.plugin_discovery_settings(id.clone()).await?;
                    if let Some(edit) = edit {
                        edit(&mut settings);
                        settings = client
                            .replace_plugin_discovery_settings(
                                id.clone(),
                                settings.revision,
                                settings,
                            )
                            .await?;
                    }
                    Output::Settings { id, settings }
                }
                Self::Scan => Output::Scan(Client::for_desktop(mock)?.discovery_report().await?),
                Self::Local(action) => {
                    Output::Local(Client::for_desktop(mock)?.local_plugins(action).await?)
                }
            })
        };
        work.await.map_err(|error| {
            error
                .downcast_ref::<legion_app::IpcError>()
                .map(|_| format!("后台请求失败：{error}"))
                .unwrap_or_else(|| error.to_string())
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Feedback {
    Quiet,
    Busy,
}

thread_local! {
    static ACTIVE_CONTROLS: RefCell<Option<(Weak<AppWindow>, RcWeak<Controls>)>> =
        const { RefCell::new(None) };
}

pub(crate) struct Controls {
    mock: bool,
    update: RefCell<Option<Update>>,
    installer: RefCell<Option<Arc<Mutex<PreparedInstaller>>>>,
    dismissed_version: RefCell<Option<String>>,
    quiet_release_check: Cell<bool>,
    catalog: RefCell<Option<Arc<Catalog>>>,
    working: RefCell<[Option<Work>; 4]>,
    entered_library: Cell<bool>,
    was_connected: Cell<bool>,
    loaded_local: Cell<bool>,
    loaded_settings: Cell<bool>,
    local_allow_rollback: Cell<Option<bool>>,
    output: mpsc::Sender<WorkerEvent>,
    incoming: mpsc::Receiver<WorkerEvent>,
}

struct Work {
    cancel: Option<oneshot::Sender<()>>,
}

struct ReleasePreview<'a> {
    version: &'a str,
    published_at: &'a str,
    installer_size: usize,
    summary: &'a str,
    highlights: &'a [String],
    notes_available: bool,
}

impl ReleasePreview<'_> {
    fn render(&self, device: &Device) {
        device.set_release_version(self.version.into());
        device.set_release_published_at(self.published_at.into());
        device.set_release_size_text(format!("{:.1} MB", megabytes(self.installer_size)).into());
        device.set_release_summary(self.summary.into());
        device.set_release_notes_available(self.notes_available);
        sync_model(
            &device.get_release_highlights(),
            self.highlights
                .iter()
                .map(|item| item.as_str().into())
                .collect(),
            |next| device.set_release_highlights(next),
        );
    }
}

pub(crate) fn bind_update_preview(
    window: &AppWindow,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let current = Version::parse(APP_VERSION)?;
    let next_minor = current
        .minor
        .checked_add(1)
        .ok_or_else(|| io::Error::other("无法构造模拟版本号。"))?;
    let version = Version::new(current.major, next_minor, 0).to_string();
    let device = window.global::<Device>();
    device.set_notice("离线更新演示".into());
    ReleasePreview {
        version: &version,
        published_at: "",
        installer_size: 18_600_000,
        summary: "这是模拟检测到的新版本，用于检查更新提示和特性预览。",
        highlights: &[
            "启动后在侧栏提示发现新版本。".into(),
            "查看新版本特性，并选择暂不更新或跳过此版本。".into(),
            "正式更新会在校验安装包后等待用户确认安装。".into(),
        ],
        notes_available: false,
    }
    .render(&device);

    let handle = window.as_weak();
    slint::Timer::single_shot(Duration::from_secs(2), move || {
        if let Some(window) = handle.upgrade() {
            let device = window.global::<Device>();
            if !device.get_release_available() {
                device.set_release_available(true);
                device.set_release_badge_visible(true);
            }
        }
    });
    let handle = window.as_weak();
    device.on_release_action(move |action| {
        let Some(window) = handle.upgrade() else {
            return;
        };
        let device = window.global::<Device>();
        match action {
            ReleaseAction::Check => {
                device.set_release_available(true);
                device.set_release_badge_visible(true);
                device.set_release_error(false);
                device.set_release_dialog_open(true);
            }
            ReleaseAction::OpenDialog if device.get_release_available() => {
                device.set_release_error(false);
                device.set_release_dialog_open(true);
            }
            ReleaseAction::CloseDialog => device.set_release_dialog_open(false),
            ReleaseAction::Dismiss | ReleaseAction::Skip => {
                device.set_release_dialog_open(false);
                device.set_release_badge_visible(false);
            }
            ReleaseAction::Download => {
                device.set_release_error(true);
                device.set_release_status("此演示仅提供更新预览。".into());
            }
            _ => {}
        }
    });
    Ok(())
}

fn notify_worker_event(output: &mpsc::Sender<WorkerEvent>, event: WorkerEvent) {
    let _ = output.send(event);
    let _ = slint::invoke_from_event_loop(|| {
        ACTIVE_CONTROLS.with(|active| {
            let pair = active.borrow().clone();
            if let Some((window, controls)) = pair
                && let (Some(window), Some(controls)) = (window.upgrade(), controls.upgrade())
            {
                controls.drain(&window);
            }
        });
    });
}

impl Controls {
    fn start(&self, device: &Device, slot: usize, job: Job, feedback: Feedback, message: &str) {
        let mut working = self.working.borrow_mut();
        if working[slot].is_some() {
            return;
        }
        let (cancel, stop) = oneshot::channel();
        let output = self.output.clone();
        let mock = self.mock;
        let quiet_check = matches!(job, Job::Check { silent: true });
        let download_size = match &job {
            Job::Download(update) => Some(update.installer_size()),
            _ => None,
        };
        let can_cancel = matches!(job, Job::Check { .. } | Job::Download(_));
        let worker = thread::Builder::new()
            .name("legion-ui-release".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| error.to_string())
                    .and_then(|runtime| {
                        runtime.block_on(async {
                            let mut last_progress = Instant::now();
                            let run = job.run(mock, |received, total| {
                                if received == total
                                    || last_progress.elapsed() >= Duration::from_millis(80)
                                {
                                    last_progress = Instant::now();
                                    notify_worker_event(
                                        &output,
                                        WorkerEvent::Progress(received, total),
                                    );
                                }
                            });
                            tokio::select! {
                                biased;
                                _ = stop => Err("已取消。".into()),
                                result = run => result,
                            }
                        })
                    });
                notify_worker_event(&output, WorkerEvent::Finished(slot, Box::new(result)));
            });
        if let Err(error) = worker {
            if !quiet_check {
                if slot == RELEASE {
                    self.release_error(device, &error.to_string());
                } else {
                    self.message(device, slot, &error.to_string());
                }
            }
            return;
        }
        working[slot] = Some(Work {
            cancel: Some(cancel),
        });
        if slot == RELEASE {
            self.quiet_release_check.set(quiet_check);
            if !quiet_check {
                device.set_release_error(false);
                device.set_release_cancellable(can_cancel);
            }
            if let Some(total) = download_size {
                device.set_release_downloading(true);
                render_download_progress(device, 0, total);
            }
        }
        if feedback == Feedback::Busy {
            if !message.is_empty() {
                self.message(device, slot, message);
            }
            match slot {
                RELEASE => device.set_release_busy(true),
                REGISTRY => device.set_registry_busy(true),
                LOCAL => device.set_local_busy(true),
                _ => device.set_library_scan_busy(true),
            }
        }
    }

    fn message(&self, device: &Device, slot: usize, text: &str) {
        match slot {
            RELEASE => device.set_release_status(text.into()),
            REGISTRY => device.set_registry_status(text.into()),
            LOCAL => device.set_local_status(text.into()),
            _ => device.set_library_scan_status(text.into()),
        }
    }

    fn release_error(&self, device: &Device, message: &str) {
        device.set_release_error(true);
        self.message(device, RELEASE, message);
    }

    pub(crate) fn schedule_startup_check(self: &Rc<Self>, window: &AppWindow) {
        if self.mock {
            return;
        }
        let handle = window.as_weak();
        let control = Rc::downgrade(self);
        slint::Timer::single_shot(Duration::from_secs(2), move || {
            if let (Some(window), Some(control)) = (handle.upgrade(), control.upgrade())
                && config::should_auto_check_update(
                    config::auto_check_update(),
                    config::last_update_check_at(),
                    unix_secs(),
                    config::AUTO_UPDATE_CHECK_INTERVAL_SECS,
                )
            {
                control.start(
                    &window.global::<Device>(),
                    RELEASE,
                    Job::Check { silent: true },
                    Feedback::Quiet,
                    "",
                );
            }
        });
    }

    fn check_manually(&self, device: &Device) {
        if device.get_release_busy() {
            return;
        }
        let message = "正在检查更新…";
        if self.quiet_release_check.replace(false) {
            self.message(device, RELEASE, message);
            device.set_release_error(false);
            device.set_release_cancellable(true);
            device.set_release_busy(true);
        } else {
            self.start(
                device,
                RELEASE,
                Job::Check { silent: false },
                Feedback::Busy,
                message,
            );
        }
    }

    fn apply_update(&self, device: &Device, update: Option<Update>, silent: bool) {
        let _ = config::set_last_update_check_at(unix_secs());
        let current = self.update.borrow();
        if current.as_ref().map(Update::version) != update.as_ref().map(Update::version) {
            self.installer.take();
            device.set_release_prepared(false);
            device.set_release_progress(0.0);
            device.set_release_progress_text("".into());
        }
        drop(current);
        device.set_release_available(update.is_some());
        if let Some(update) = &update {
            let version = update.version();
            ReleasePreview {
                version,
                published_at: update.published_at(),
                installer_size: update.installer_size(),
                summary: update.summary(),
                highlights: update.highlights(),
                notes_available: valid_notes_url(update.notes_url()),
            }
            .render(device);
            let show_badge = !silent
                || (!config::is_update_version_skipped(
                    version,
                    config::skipped_update_version().as_deref(),
                ) && !config::is_update_version_skipped(
                    version,
                    self.dismissed_version.borrow().as_deref(),
                ));
            device.set_release_badge_visible(show_badge);
            if !silent {
                self.message(
                    device,
                    RELEASE,
                    &format!("发现新版本 {version}（当前 {APP_VERSION}）。"),
                );
                device.set_release_dialog_open(true);
            }
        } else {
            device.set_release_badge_visible(false);
            device.set_release_dialog_open(false);
            device.set_release_version("".into());
            device.set_release_published_at("".into());
            device.set_release_size_text("".into());
            device.set_release_summary("".into());
            device.set_release_notes_available(false);
            sync_model(&device.get_release_highlights(), Vec::new(), |next| {
                device.set_release_highlights(next);
            });
            if !silent {
                self.message(
                    device,
                    RELEASE,
                    &format!("当前版本 {APP_VERSION} 已是最新。"),
                );
            }
        }
        self.update.replace(update);
    }

    pub(crate) fn poll(&self, window: &AppWindow) {
        let device = window.global::<Device>();
        let connected = device.get_connected();
        let page = device.get_page();
        let in_library = connected
            && (page == Page::Plugins
                || (page == Page::Automation
                    && device.get_game_tab()
                    && !device.get_overlay_detail()));
        let was_in_library = self.entered_library.replace(in_library);
        let was_connected = self.was_connected.replace(connected);
        if !connected {
            self.loaded_local.set(false);
            self.loaded_settings.set(false);
        } else if (connected && !was_connected) || (in_library && !was_in_library) {
            if !self.loaded_settings.get() {
                self.start(
                    &device,
                    REGISTRY,
                    Job::Settings(device.get_library_target().to_string(), None),
                    Feedback::Quiet,
                    "",
                );
            }
            if !self.loaded_local.get() {
                self.start(
                    &device,
                    LOCAL,
                    Job::Local(LocalPluginAction::Status),
                    Feedback::Quiet,
                    "",
                );
            }
        }
        self.drain(window);
    }

    fn drain(&self, window: &AppWindow) {
        let device = window.global::<Device>();
        for event in self.incoming.try_iter() {
            let (slot, result) = match event {
                WorkerEvent::Progress(received, total) => {
                    render_download_progress(&device, received, total);
                    continue;
                }
                WorkerEvent::Finished(slot, result) => (slot, *result),
            };
            self.working.borrow_mut()[slot] = None;
            let silent = slot == RELEASE && self.quiet_release_check.replace(false);
            match slot {
                RELEASE => {
                    if !silent {
                        device.set_release_busy(false);
                        device.set_release_cancellable(false);
                    }
                    if device.get_release_downloading() {
                        device.set_release_downloading(false);
                        if result.is_err() {
                            device.set_release_progress(0.0);
                            device.set_release_progress_text("".into());
                        }
                    }
                }
                REGISTRY => device.set_registry_busy(false),
                LOCAL => device.set_local_busy(false),
                _ => device.set_library_scan_busy(false),
            }
            match result {
                Ok(Output::Update(update)) => {
                    self.apply_update(&device, update, silent);
                }
                Ok(Output::Prepared(installer)) => {
                    self.message(
                        &device,
                        RELEASE,
                        &format!("{} 安装包已下载并校验。", installer.version()),
                    );
                    self.installer
                        .replace(Some(Arc::new(Mutex::new(installer))));
                    device.set_release_prepared(true);
                }
                Ok(Output::Launched) => {
                    let _ = slint::quit_event_loop();
                }
                Ok(Output::Catalog(catalog)) => {
                    let installed = device.get_installed_plugins();
                    let rows = catalog
                        .plugins()
                        .iter()
                        .filter(|plugin| matches!(plugin.kind.as_str(), "game_discovery" | "event"))
                        .filter_map(|plugin| {
                            let (_, version) =
                                catalog.compatible(&plugin.id, HOST_VERSION, APP_VERSION)?;
                            let current = installed
                                .iter()
                                .find(|row| row.id.as_str() == plugin.id.as_str());
                            Some(RegistryRow {
                                id: plugin.id.as_str().into(),
                                name: plugin.name.as_str().into(),
                                version: version.version.as_str().into(),
                                summary: plugin.summary.as_str().into(),
                                trust: trust_label(&plugin.trust_tier).into(),
                                kind: plugin.kind.as_str().into(),
                                slot_hint: catalog_slot_hint(&plugin.kind).into(),
                                installed_version: current
                                    .as_ref()
                                    .map(|row| row.version.clone())
                                    .unwrap_or_default(),
                                installed_enabled: current.is_some_and(|row| row.enabled),
                            })
                        })
                        .collect::<Vec<_>>();
                    self.message(
                        &device,
                        REGISTRY,
                        if rows.is_empty() {
                            "暂无兼容插件。"
                        } else {
                            ""
                        },
                    );
                    sync_model(&device.get_registry_items(), rows, |next| {
                        device.set_registry_items(next)
                    });
                    self.catalog.replace(Some(Arc::new(catalog)));
                }
                Ok(Output::Installed {
                    id,
                    settings,
                    local,
                }) => {
                    self.loaded_local.set(true);
                    self.local_allow_rollback.set(None);
                    apply_local_plugins(&device, local);
                    if settings.effective_kind() == "game_discovery"
                        && device.get_library_target() == id
                    {
                        render_settings(&device, &settings);
                    }
                    self.message(
                        &device,
                        REGISTRY,
                        &format!("已安装 {id}，可在下方「已安装插件」中启用。"),
                    );
                }
                Ok(Output::Settings { id, settings }) => {
                    self.loaded_settings.set(true);
                    if id == SCANNER {
                        render_official(&device, &settings);
                    }
                    if device.get_library_target() == id {
                        render_settings(&device, &settings);
                        if !settings.enabled {
                            clear_scan_feedback(&device, &id);
                            if let Some(fallback) = first_enabled_discovery(&device, Some(&id)) {
                                device.invoke_library_configure(fallback.into());
                            }
                        }
                    } else if !device.get_library_slot_active()
                        && settings.effective_kind() == "game_discovery"
                        && settings.version.is_some()
                        && settings.enabled
                    {
                        device.set_library_target(id.as_str().into());
                        render_settings(&device, &settings);
                    }
                    let remaining = device
                        .get_library_pending()
                        .iter()
                        .filter(|row| {
                            if row.plugin != id {
                                return true;
                            }
                            let Some(source) = parse_source(row.source.as_str()) else {
                                return false;
                            };
                            [&settings.approved_roots, &settings.rejected_roots]
                                .iter()
                                .all(|roots| {
                                    roots.get(&source).is_none_or(|paths| {
                                        !paths.iter().any(|path| {
                                            path.eq_ignore_ascii_case(row.path.as_str())
                                        })
                                    })
                                })
                        })
                        .collect::<Vec<_>>();
                    sync_model(&device.get_library_pending(), remaining, |next| {
                        device.set_library_pending(next)
                    });
                    if !device.get_registry_status().is_empty() {
                        self.message(&device, REGISTRY, "");
                    }
                }
                Ok(Output::Uninstalled {
                    id,
                    settings,
                    local,
                }) => {
                    self.loaded_local.set(true);
                    self.local_allow_rollback.set(None);
                    apply_local_plugins(&device, local);
                    if id == SCANNER {
                        render_official(&device, &settings);
                    }
                    clear_scan_feedback(&device, &id);
                    if device.get_library_target() == id {
                        render_settings(&device, &settings);
                        if let Some(fallback) = first_enabled_discovery(&device, Some(&id)) {
                            device.invoke_library_configure(fallback.into());
                        }
                    }
                    self.message(&device, REGISTRY, &format!("已卸载 {id}。"));
                }
                Ok(Output::Scan(report)) => show_scan(&device, &report),
                Ok(Output::Local(status)) => {
                    self.loaded_local.set(true);
                    self.local_allow_rollback.set(None);
                    apply_local_plugins(&device, status);
                    if slot == LOCAL {
                        if !device.get_local_status().is_empty() {
                            self.message(&device, LOCAL, "");
                        }
                    } else if !device.get_registry_status().is_empty() {
                        self.message(&device, REGISTRY, "");
                    }
                }
                Err(_) if silent => {}
                Err(error) if slot == RELEASE => self.release_error(&device, &error),
                Err(error) => {
                    if slot == LOCAL
                        && let Some(previous) = self.local_allow_rollback.take()
                    {
                        device.set_local_allowed(previous);
                    }
                    self.message(&device, slot, &error);
                }
            }
        }
    }

    fn change(&self, device: &Device, id: &str, edit: impl FnOnce(&mut Settings) + Send + 'static) {
        self.start(
            device,
            REGISTRY,
            Job::Settings(id.into(), Some(Box::new(edit))),
            Feedback::Quiet,
            "",
        );
    }
}

pub(crate) fn bind(window: &AppWindow, mock: bool) -> Rc<Controls> {
    let (output, incoming) = mpsc::channel();
    let controls = Rc::new(Controls {
        mock,
        update: Default::default(),
        installer: Default::default(),
        dismissed_version: Default::default(),
        quiet_release_check: Default::default(),
        catalog: Default::default(),
        working: Default::default(),
        entered_library: Default::default(),
        was_connected: Default::default(),
        loaded_local: Default::default(),
        loaded_settings: Default::default(),
        local_allow_rollback: Default::default(),
        output,
        incoming,
    });
    ACTIVE_CONTROLS.with(|active| {
        *active.borrow_mut() = Some((window.as_weak(), Rc::downgrade(&controls)));
    });
    let device = window.global::<Device>();
    let handle = window.as_weak();
    let control = controls.clone();
    device.on_release_action(move |action| {
        let Some(window) = handle.upgrade() else {
            return;
        };
        let device = window.global::<Device>();
        match action {
            ReleaseAction::Check => control.check_manually(&device),
            ReleaseAction::OpenDialog if control.update.borrow().is_some() => {
                if !device.get_release_dialog_open() {
                    device.set_release_error(false);
                    device.set_release_dialog_open(true);
                }
            }
            ReleaseAction::CloseDialog if !device.get_release_downloading() => {
                device.set_release_dialog_open(false);
            }
            ReleaseAction::Dismiss if !device.get_release_busy() => {
                control
                    .dismissed_version
                    .replace(Some(device.get_release_version().to_string()));
                device.set_release_dialog_open(false);
                device.set_release_badge_visible(false);
            }
            ReleaseAction::Skip if !device.get_release_busy() => {
                let version = device.get_release_version();
                match config::set_skipped_update_version(Some(version.as_str())) {
                    Ok(()) => {
                        device.set_release_dialog_open(false);
                        device.set_release_badge_visible(false);
                    }
                    Err(error) => {
                        control.release_error(&device, &format!("无法保存跳过的版本（{error}）。"))
                    }
                }
            }
            ReleaseAction::OpenNotes => {
                if let Some(update) = control.update.borrow().as_ref()
                    && let Err(error) = open_release_notes(&window, update.notes_url())
                {
                    control.release_error(&device, &error.to_string());
                }
            }
            ReleaseAction::Download if !device.get_release_prepared() => {
                if let Some(update) = control.update.borrow().clone() {
                    control.start(
                        &device,
                        RELEASE,
                        Job::Download(Box::new(update)),
                        Feedback::Busy,
                        "正在下载并校验安装包…",
                    );
                }
            }
            ReleaseAction::Install
                if device.get_release_dialog_open() && !device.get_release_busy() =>
            {
                if let Some(installer) = control.installer.borrow().clone() {
                    control.start(
                        &device,
                        RELEASE,
                        Job::Launch(installer),
                        Feedback::Busy,
                        "正在确认游戏状态并启动安装…",
                    );
                }
            }
            ReleaseAction::Cancel if device.get_release_cancellable() => {
                if let Some(signal) = control.working.borrow_mut()[RELEASE]
                    .as_mut()
                    .and_then(|work| work.cancel.take())
                {
                    let _ = signal.send(());
                }
            }
            ReleaseAction::Catalog => control.start(
                &device,
                REGISTRY,
                Job::Catalog,
                Feedback::Busy,
                "正在下载并验签插件目录…",
            ),
            ReleaseAction::LibraryRefresh => {
                control.start(
                    &device,
                    LOCAL,
                    Job::Local(LocalPluginAction::Status),
                    Feedback::Busy,
                    "",
                );
                control.start(
                    &device,
                    REGISTRY,
                    Job::Settings(device.get_library_target().to_string(), None),
                    Feedback::Busy,
                    "",
                );
            }
            ReleaseAction::Scan => {
                control.start(&device, SCAN, Job::Scan, Feedback::Busy, "正在扫描游戏库…")
            }
            ReleaseAction::AddDirectory => {
                if let Some(path) = pick_directory(&window) {
                    control.change(
                        &device,
                        device.get_library_target().as_str(),
                        move |settings| {
                            if !settings
                                .custom_directories
                                .iter()
                                .any(|entry| entry.path.eq_ignore_ascii_case(&path))
                            {
                                settings.custom_directories.push(CustomDirectory {
                                    path,
                                    enabled: true,
                                });
                            }
                            if let Some(enabled) = settings.sources.get_mut(&Source::CustomDir) {
                                *enabled = true;
                            }
                        },
                    );
                }
            }
            _ => {}
        }
    });
    let control = controls.clone();
    let handle = window.as_weak();
    device.on_library_configure(move |id| {
        if let Some(window) = handle.upgrade() {
            let device = window.global::<Device>();
            if !device.get_registry_busy() {
                if device.get_library_target() != id {
                    render_settings(&device, &Settings::default());
                    device.set_library_target(id.clone());
                }
                control.start(
                    &device,
                    REGISTRY,
                    Job::Settings(id.to_string(), None),
                    Feedback::Quiet,
                    "",
                );
            }
        }
    });
    let bind_local = |view: Weak<AppWindow>, controls: Rc<Controls>| {
        move |action: LocalPluginAction, feedback: Feedback, message: &str| {
            if let Some(window) = view.upgrade() {
                controls.start(
                    &window.global::<Device>(),
                    LOCAL,
                    Job::Local(action),
                    feedback,
                    message,
                );
            }
        }
    };
    let control = controls.clone();
    let handle = window.as_weak();
    device.on_local_allow(move |allow| {
        let Some(window) = handle.upgrade() else {
            return;
        };
        if control.working.borrow()[LOCAL].is_some() {
            return;
        }
        let device = window.global::<Device>();
        let previous = device.get_local_allowed();
        if previous != allow {
            control.local_allow_rollback.set(Some(previous));
            device.set_local_allowed(allow);
        }
        control.start(
            &device,
            LOCAL,
            Job::Local(LocalPluginAction::Allow(allow)),
            Feedback::Quiet,
            "",
        );
    });
    let local = bind_local(window.as_weak(), controls.clone());
    let handle = window.as_weak();
    device.on_local_import(move || {
        if let Some(window) = handle.upgrade()
            && let Some(path) = pick_directory(&window)
        {
            local(
                LocalPluginAction::Import(path),
                Feedback::Busy,
                "正在校验并导入本地插件…",
            );
        }
    });
    let local = bind_local(window.as_weak(), controls.clone());
    device.on_local_toggle(move |id, fingerprint, enable| {
        if enable {
            if mock {
                local(
                    LocalPluginAction::Approve {
                        id: id.to_string(),
                        fingerprint: fingerprint.to_string(),
                    },
                    Feedback::Quiet,
                    "",
                );
            } else {
                local(
                    LocalPluginAction::Approve {
                        id: id.to_string(),
                        fingerprint: fingerprint.to_string(),
                    },
                    Feedback::Busy,
                    "请在后台服务的授权窗口中核对指纹并确认。",
                );
            }
        } else {
            local(
                LocalPluginAction::Revoke(id.to_string()),
                Feedback::Quiet,
                "",
            );
        }
    });
    let local = bind_local(window.as_weak(), controls.clone());
    device.on_local_remove(move |id| {
        local(
            LocalPluginAction::Remove(id.to_string()),
            Feedback::Quiet,
            "",
        );
    });
    let control = controls.clone();
    let handle = window.as_weak();
    device.on_installed_plugin_toggle(move |id, enabled| {
        let Some(window) = handle.upgrade() else {
            return;
        };
        let device = window.global::<Device>();
        let row = device
            .get_installed_plugins()
            .iter()
            .find(|item| item.id == id);
        let id_str = id.to_string();
        let control = control.clone();
        let apply = move |window: &AppWindow| {
            let device = window.global::<Device>();
            control.start(
                &device,
                REGISTRY,
                Job::SetInstalledEnabled(id_str.clone(), enabled),
                Feedback::Quiet,
                "",
            );
        };
        if !enabled {
            apply(&window);
        } else {
            let prompt = match row {
                Some(row) if !row.permissions.is_empty() => {
                    format!("确认启用插件「{}」？\n\n{}", row.name, row.permissions)
                }
                Some(row) => format!("确认启用插件「{}」？", row.name),
                None => format!("确认启用插件 {id}？"),
            };
            confirm_deferred(handle.clone(), prompt, apply);
        }
    });
    let control = controls.clone();
    let handle = window.as_weak();
    device.on_registry_download(move |id| {
        if let (Some(window), Some(catalog)) = (handle.upgrade(), control.catalog.borrow().clone())
        {
            control.start(
                &window.global::<Device>(),
                REGISTRY,
                Job::Install(catalog, id.to_string()),
                Feedback::Busy,
                "正在下载并验签插件…",
            );
        }
    });
    let control = controls.clone();
    let handle = window.as_weak();
    device.on_registry_uninstall(move |id| {
        if let Some(window) = handle.upgrade() {
            control.start(
                &window.global::<Device>(),
                REGISTRY,
                Job::Uninstall(id.to_string()),
                Feedback::Quiet,
                "",
            );
        }
    });
    let control = controls.clone();
    let handle = window.as_weak();
    device.on_official_scanner_enable(move |enabled| {
        let apply = {
            let control = control.clone();
            move |window: &AppWindow| {
                let device = window.global::<Device>();
                if enabled && !device.get_library_slot_active() {
                    device.set_library_target(SCANNER.into());
                }
                control.change(&device, SCANNER, move |settings| {
                    settings.enabled = enabled;
                    if enabled {
                        settings.approved_permissions = vec![PERMISSION.into()];
                        if settings.sources.values().all(|enabled| !enabled)
                            && let Some(steam) = settings.sources.get_mut(&Source::Steam)
                        {
                            *steam = true;
                        }
                    } else {
                        settings.approved_permissions.clear();
                    }
                });
            }
        };
        if !enabled {
            if let Some(window) = handle.upgrade() {
                apply(&window);
            }
        } else {
            confirm_deferred(
                handle.clone(),
                "授权游戏库扫描插件只读访问已允许的库目录和平台注册表项？".into(),
                apply,
            );
        }
    });
    let handle = window.as_weak();
    device.on_open_plugin_slot(move |id| {
        if let Some(window) = handle.upgrade() {
            let device = window.global::<Device>();
            if device.get_library_target() != id {
                device.invoke_library_configure(id);
            }
            device.set_overlay_detail(false);
            device.set_game_tab(true);
            device.set_page(Page::Automation);
        }
    });
    let control = controls.clone();
    let handle = window.as_weak();
    device.on_library_enable(move |enabled| {
        if let Some(window) = handle.upgrade()
            && (!enabled
                || confirm(
                    &window,
                    "授权游戏库扫描插件只读访问已允许的库目录和平台注册表项？",
                ))
        {
            let device = window.global::<Device>();
            control.change(
                &device,
                device.get_library_target().as_str(),
                move |settings| {
                    settings.enabled = enabled;
                    if enabled {
                        settings.approved_permissions = vec![PERMISSION.into()];
                        if settings.sources.values().all(|enabled| !enabled)
                            && let Some(steam) = settings.sources.get_mut(&Source::Steam)
                        {
                            *steam = true;
                        }
                    } else {
                        settings.approved_permissions.clear();
                    }
                },
            );
        }
    });
    let change = |view: Weak<AppWindow>, controls: Rc<Controls>| {
        move |edit: SettingsEdit| {
            if let Some(window) = view.upgrade() {
                let device = window.global::<Device>();
                controls.change(&device, device.get_library_target().as_str(), edit);
            }
        }
    };
    let edit = change(window.as_weak(), controls.clone());
    device.on_library_auto(move |value| {
        edit(Box::new(move |settings| settings.scan_on_open = value))
    });
    let edit = change(window.as_weak(), controls.clone());
    device.on_library_source(move |id, enabled| {
        if let Some(source) = parse_source(id.as_str()) {
            edit(Box::new(move |settings| {
                if let Some(value) = settings.sources.get_mut(&source) {
                    *value = enabled;
                }
            }));
        }
    });
    let edit = change(window.as_weak(), controls.clone());
    device.on_library_directory(move |path, enabled| {
        edit(Box::new(move |settings| {
            if let Some(entry) = settings
                .custom_directories
                .iter_mut()
                .find(|entry| entry.path == path.as_str())
            {
                entry.enabled = enabled;
            }
        }));
    });
    let edit = change(window.as_weak(), controls.clone());
    device.on_library_remove_directory(move |path| {
        edit(Box::new(move |settings| {
            settings
                .custom_directories
                .retain(|entry| entry.path != path.as_str())
        }));
    });
    let control = controls.clone();
    let view = window.as_weak();
    device.on_library_path(move |id, source, path, approve| {
        let Some(source) = parse_source(source.as_str()) else {
            return;
        };
        let apply = {
            let control = control.clone();
            let id = id.clone();
            let path = path.clone();
            move |window: &AppWindow| {
                let device = window.global::<Device>();
                if device.get_library_pending().iter().any(|row| {
                    row.plugin == id && row.source == source.as_str() && row.path == path
                }) {
                    control.change(&device, id.as_str(), move |settings| {
                        for paths in [&mut settings.approved_roots, &mut settings.rejected_roots] {
                            paths
                                .entry(source)
                                .or_default()
                                .retain(|entry| !entry.eq_ignore_ascii_case(path.as_str()));
                        }
                        let choices = if approve {
                            &mut settings.approved_roots
                        } else {
                            &mut settings.rejected_roots
                        };
                        choices.entry(source).or_default().push(path.to_string());
                    });
                }
            }
        };
        if !approve {
            if let Some(window) = view.upgrade() {
                apply(&window);
            }
        } else {
            confirm_deferred(
                view.clone(),
                format!("授权插件 {id} 读取此目录？\n\n{path}"),
                apply,
            );
        }
    });
    controls
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn megabytes(bytes: usize) -> f64 {
    bytes as f64 / 1_000_000.0
}

fn render_download_progress(device: &Device, received: usize, total: usize) {
    let fraction = received as f64 / total as f64;
    device.set_release_progress(fraction as f32);
    device.set_release_progress_text(
        format!(
            "{:.1} / {:.1} MB ({:.0}%)",
            megabytes(received),
            megabytes(total),
            fraction * 100.0
        )
        .into(),
    );
}

fn valid_notes_url(url: &str) -> bool {
    url.starts_with(&format!(
        "https://github.com/{}/releases/tag/v",
        legion_update::RELEASE_REPO
    )) && !url.chars().any(char::is_control)
}

fn open_release_notes(window: &AppWindow, url: &str) -> io::Result<()> {
    if !valid_notes_url(url) {
        return Err(io::Error::other("发行说明地址不受信任。"));
    }
    let uri = url.encode_utf16().chain([0]).collect::<Vec<_>>();
    let result = unsafe {
        ShellExecuteW(
            hwnd(window).unwrap_or_default(),
            w!("open"),
            uri.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        return Err(io::Error::other(format!(
            "无法打开发行说明（{}）。",
            result as isize
        )));
    }
    Ok(())
}

fn render_official(device: &Device, settings: &Settings) {
    device.set_official_scanner_version(settings.version.as_deref().unwrap_or_default().into());
    device.set_official_scanner_enabled(settings.version.is_some() && settings.enabled);
}

fn render_settings(device: &Device, settings: &Settings) {
    let active = settings.version.is_some() && settings.enabled;
    device.set_library_version(settings.version.as_deref().unwrap_or_default().into());
    device.set_library_enabled(settings.enabled);
    device.set_library_slot_active(active);
    device.set_library_auto_scan(settings.scan_on_open);
    sync_model(
        &device.get_library_sources(),
        settings
            .sources
            .iter()
            .map(|(&source, &enabled)| LibrarySource {
                id: source.as_str().into(),
                name: source_name(source).into(),
                enabled,
            })
            .collect(),
        |next| device.set_library_sources(next),
    );
    sync_model(
        &device.get_library_directories(),
        settings
            .custom_directories
            .iter()
            .map(|directory| LibraryDirectory {
                path: directory.path.as_str().into(),
                enabled: directory.enabled,
            })
            .collect(),
        |next| device.set_library_directories(next),
    );
}

fn clear_scan_feedback(device: &Device, id: &str) {
    let remaining = device
        .get_library_pending()
        .iter()
        .filter(|row| row.plugin != id)
        .collect::<Vec<_>>();
    sync_model(&device.get_library_pending(), remaining, |next| {
        device.set_library_pending(next)
    });
    if device.get_library_target() == id {
        device.set_library_scan_status("".into());
        device.set_library_errors(model(Vec::new()));
    }
}

fn first_enabled_discovery(device: &Device, exclude: Option<&str>) -> Option<String> {
    if let Some(found) = device.get_installed_plugins().iter().find(|item| {
        item.kind == "game_discovery" && item.enabled && exclude != Some(item.id.as_str())
    }) {
        return Some(found.id.to_string());
    }
    if exclude != Some(SCANNER) && device.get_official_scanner_enabled() {
        return Some(SCANNER.into());
    }
    device
        .get_local_items()
        .iter()
        .find(|item| {
            item.kind == "game_discovery" && item.enabled && exclude != Some(item.id.as_str())
        })
        .map(|item| item.id.to_string())
}

fn apply_local_plugins(device: &Device, status: LocalPlugins) {
    if device.get_local_allowed() != status.allowed {
        device.set_local_allowed(status.allowed);
    }
    let nav_items: Vec<_> = device.get_plugin_nav_items().iter().collect();
    let installed: Vec<InstalledPluginRow> = status
        .installed
        .into_iter()
        .map(|item| {
            let display_name = item
                .name
                .unwrap_or_else(|| default_plugin_name(&item.id).into());
            let (has_action, action_label, sidebar_view_id) =
                resolve_plugin_action(&item.id, &item.kind, &nav_items);
            InstalledPluginRow {
                id: item.id.into(),
                name: display_name.into(),
                version: item.version.into(),
                kind: item.kind.as_str().into(),
                trust: trust_label(&item.trust_tier).into(),
                permissions: format_permissions(&item.permissions).into(),
                slot_hint: format_slot_hint(&item.kind, &item.ui_slots).into(),
                enabled: item.enabled,
                has_action,
                action_label: action_label.into(),
                sidebar_view_id: sidebar_view_id.into(),
                error: item.error.unwrap_or_default().into(),
            }
        })
        .collect();
    if let Some(scanner) = installed.iter().find(|row| row.id == SCANNER) {
        device.set_official_scanner_version(scanner.version.clone());
        device.set_official_scanner_enabled(scanner.enabled);
    } else {
        device.set_official_scanner_version("".into());
        device.set_official_scanner_enabled(false);
    }
    let items: Vec<LocalPluginRow> = status
        .items
        .into_iter()
        .map(|item| {
            let kind = if item.kind.is_empty() {
                "game_discovery".to_string()
            } else {
                item.kind
            };
            let display_name = item.name.unwrap_or_else(|| item.id.clone());
            let (has_action, action_label, sidebar_view_id) =
                resolve_plugin_action(&item.id, &kind, &nav_items);
            LocalPluginRow {
                id: item.id.into(),
                name: display_name.into(),
                kind: kind.as_str().into(),
                version: item.version.into(),
                permissions: format_permissions(&item.permissions).into(),
                slot_hint: format_slot_hint(&kind, &item.ui_slots).into(),
                fingerprint: item.fingerprint.unwrap_or_default().into(),
                file_count: item.file_count as i32,
                enabled: item.enabled,
                has_action,
                action_label: action_label.into(),
                sidebar_view_id: sidebar_view_id.into(),
                error: item.error.unwrap_or_default().into(),
            }
        })
        .collect();

    sync_model(&device.get_installed_plugins(), installed.clone(), |next| {
        device.set_installed_plugins(next)
    });
    sync_model(&device.get_local_items(), items, |next| {
        device.set_local_items(next)
    });
    sync_registry_installed_state(device, &installed);

    let target = device.get_library_target();
    let target_still_enabled = installed
        .iter()
        .any(|item| item.id == target && item.kind == "game_discovery" && item.enabled)
        || device
            .get_local_items()
            .iter()
            .any(|item| item.id == target && item.kind == "game_discovery" && item.enabled);
    if !target_still_enabled {
        if let Some(next) = first_enabled_discovery(device, None) {
            device.invoke_library_configure(next.into());
        } else if device.get_library_slot_active()
            || device.get_library_enabled()
            || !device.get_library_version().is_empty()
        {
            render_settings(device, &Settings::default());
        }
    } else if !device.get_library_slot_active() {
        device.invoke_library_configure(target);
    }
}

fn sync_registry_installed_state(device: &Device, installed: &[InstalledPluginRow]) {
    let existing = device.get_registry_items();
    if existing.row_count() == 0 {
        return;
    }
    let updated: Vec<RegistryRow> = existing
        .iter()
        .map(|mut row| {
            if let Some(found) = installed.iter().find(|item| item.id == row.id) {
                row.installed_version = found.version.clone();
                row.installed_enabled = found.enabled;
            } else {
                row.installed_version = "".into();
                row.installed_enabled = false;
            }
            row
        })
        .collect();
    sync_model(&existing, updated, |next| device.set_registry_items(next));
}

pub(crate) fn refresh_action_links(device: &Device) {
    let nav_items: Vec<_> = device.get_plugin_nav_items().iter().collect();
    let installed: Vec<InstalledPluginRow> = device
        .get_installed_plugins()
        .iter()
        .map(|mut row| {
            let (has_action, action_label, sidebar_view_id) =
                resolve_plugin_action(row.id.as_str(), row.kind.as_str(), &nav_items);
            row.has_action = has_action;
            row.action_label = action_label.into();
            row.sidebar_view_id = sidebar_view_id.into();
            row
        })
        .collect();
    if !installed.is_empty() {
        sync_model(&device.get_installed_plugins(), installed, |next| {
            device.set_installed_plugins(next)
        });
    }
    let locals: Vec<LocalPluginRow> = device
        .get_local_items()
        .iter()
        .map(|mut row| {
            let (has_action, action_label, sidebar_view_id) =
                resolve_plugin_action(row.id.as_str(), row.kind.as_str(), &nav_items);
            row.has_action = has_action;
            row.action_label = action_label.into();
            row.sidebar_view_id = sidebar_view_id.into();
            row
        })
        .collect();
    if !locals.is_empty() {
        sync_model(&device.get_local_items(), locals, |next| {
            device.set_local_items(next)
        });
    }
}

fn resolve_plugin_action(
    id: &str,
    kind: &str,
    nav_items: &[crate::PluginNavItem],
) -> (bool, &'static str, String) {
    if kind == "game_discovery" {
        return (true, "前往游戏调度", String::new());
    }
    if let Some(nav) = nav_items.iter().find(|item| item.plugin_id.as_str() == id) {
        return (true, "打开扩展页", nav.view_id.to_string());
    }
    (false, "", String::new())
}

fn default_plugin_name(id: &str) -> &str {
    match id {
        SCANNER => "游戏库扫描",
        other => other,
    }
}

fn trust_label(tier: &str) -> &'static str {
    match tier {
        "official" => "官方签名",
        "community" => "社区审核签名",
        _ => "签名扩展",
    }
}

fn catalog_slot_hint(kind: &str) -> &'static str {
    match kind {
        "game_discovery" => "自动化调度 → 游戏自动调度（扫描并保存）",
        "event" => "侧边栏 / 页面扩展或后台规则",
        _ => "",
    }
}

fn format_permissions(permissions: &[String]) -> String {
    if permissions.is_empty() {
        return "权限：无需设备权限".into();
    }
    let labels: Vec<&str> = permissions
        .iter()
        .map(|key| match key.as_str() {
            "read_state" => "读取设备状态",
            "set_performance" => "切换性能模式",
            "set_conservation" => "切换电池养护",
            "game_discovery_read" => "只读访问已允许的游戏库",
            other => other,
        })
        .collect();
    format!("权限：{}", labels.join("、"))
}

fn format_slot_hint(kind: &str, slots: &[String]) -> String {
    if slots.is_empty() {
        return catalog_slot_hint(kind).into();
    }
    let labels: Vec<&str> = slots
        .iter()
        .map(|slot| match slot.as_str() {
            "sidebar" => "侧边栏独立页",
            "dashboard" => "性能总览",
            "performance" => "自定义模式",
            "gpu" => "显卡与显示",
            "battery" => "电池与电源",
            "keyboard" => "键盘与外设",
            "game_scheduler.discovery" => "自动化调度 → 游戏自动调度（扫描并保存）",
            other => other,
        })
        .collect();
    labels.join("、")
}

fn show_scan(device: &Device, report: &ScanResult) {
    let summary = format!(
        "上次扫描找到 {} 项，{} 个目录待确认{}。",
        report.candidates.len(),
        report.pending_paths.len(),
        if report.truncated {
            "，结果已截断"
        } else {
            ""
        }
    );
    device.set_library_scan_status(summary.into());
    show_scan_details(device, report);
}

pub(crate) fn show_scan_details(device: &Device, report: &ScanResult) {
    let errors = report
        .errors
        .iter()
        .map(|issue| {
            format!(
                "{} · {}：{}",
                issue.plugin_id,
                source_name(issue.source),
                issue.message
            )
            .into()
        })
        .collect();
    sync_model(&device.get_library_errors(), errors, |next| {
        device.set_library_errors(next)
    });
    let pending = report
        .pending_paths
        .iter()
        .map(|item| LibraryPath {
            plugin: item.plugin_id.as_str().into(),
            source: item.source.as_str().into(),
            label: format!("{} · {}", item.plugin_id, source_name(item.source)).into(),
            path: item.path.as_str().into(),
        })
        .collect::<Vec<_>>();
    sync_model(&device.get_library_pending(), pending, |next| {
        device.set_library_pending(next)
    });
}

fn parse_source(value: &str) -> Option<Source> {
    [
        Source::Steam,
        Source::Epic,
        Source::Ea,
        Source::Ubisoft,
        Source::CustomDir,
    ]
    .into_iter()
    .find(|source| source.as_str() == value)
}

fn source_name(source: Source) -> &'static str {
    match source {
        Source::Steam => "Steam",
        Source::Epic => "Epic Games Store",
        Source::Ea => "EA app",
        Source::Ubisoft => "Ubisoft Connect",
        Source::CustomDir => "自选目录",
    }
}

fn confirm(window: &AppWindow, message: &str) -> bool {
    let text = message.encode_utf16().chain([0]).collect::<Vec<_>>();
    unsafe {
        MessageBoxW(
            hwnd(window).unwrap_or_default(),
            text.as_ptr(),
            w!("Legion Rust"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING | MB_APPLMODAL | MB_SETFOREGROUND,
        ) == IDYES
    }
}

fn confirm_deferred(
    handle: Weak<AppWindow>,
    message: String,
    on_yes: impl FnOnce(&AppWindow) + 'static,
) {
    let mut on_yes = Some(on_yes);
    slint::Timer::single_shot(Duration::ZERO, move || {
        if let Some(window) = handle.upgrade()
            && confirm(&window, &message)
            && let Some(action) = on_yes.take()
        {
            action(&window);
        }
    });
}

fn pick_directory(window: &AppWindow) -> Option<String> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        struct Com;
        impl Drop for Com {
            fn drop(&mut self) {
                unsafe { CoUninitialize() };
            }
        }
        let _com = Com;
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog
            .SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
            .ok()?;
        dialog.Show(Some(HWND(hwnd(window)?))).ok()?;
        let path = dialog
            .GetResult()
            .ok()?
            .GetDisplayName(SIGDN_FILESYSPATH)
            .ok()?;
        let result = path.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(path.0.cast()));
        result
    }
}

#[cfg(test)]
mod tests {
    use legion_common::plugin_discovery::{InstalledPlugin, LocalPlugin};
    use slint::VecModel;

    use super::*;

    #[test]
    fn offline_preview_reveals_a_new_version_after_startup() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        bind_update_preview(&window).unwrap();

        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1_999));
        assert!(!device.get_release_badge_visible());
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
        assert!(device.get_release_badge_visible());
        assert!(!device.get_release_dialog_open());
        assert!(
            Version::parse(device.get_release_version().as_str()).unwrap()
                > Version::parse(APP_VERSION).unwrap()
        );

        device.invoke_release_action(ReleaseAction::OpenDialog);
        assert!(device.get_release_dialog_open());
        device.invoke_release_action(ReleaseAction::Download);
        assert!(device.get_release_error());
        assert!(!device.get_release_downloading());
        assert!(!device.get_release_prepared());
    }

    fn test_controls() -> Rc<Controls> {
        let (output, incoming) = mpsc::channel();
        Rc::new(Controls {
            mock: true,
            update: Default::default(),
            installer: Default::default(),
            dismissed_version: Default::default(),
            quiet_release_check: Default::default(),
            catalog: Default::default(),
            working: Default::default(),
            entered_library: Default::default(),
            was_connected: Default::default(),
            loaded_local: Default::default(),
            loaded_settings: Default::default(),
            local_allow_rollback: Default::default(),
            output,
            incoming,
        })
    }

    #[test]
    fn apply_local_plugins_reuses_vec_model_instances_in_place() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();

        let initial = LocalPlugins {
            allowed: true,
            installed: vec![InstalledPlugin {
                id: "quick-controls".into(),
                kind: "event".into(),
                name: Some("快捷控制".into()),
                version: "1.0.0".into(),
                trust_tier: "official".into(),
                enabled: false,
                permissions: vec!["read_state".into()],
                ui_slots: vec!["sidebar".into()],
                error: None,
            }],
            items: vec![LocalPlugin {
                id: "local-demo".into(),
                kind: "event".into(),
                name: Some("本地示例".into()),
                version: "0.1.0".into(),
                enabled: false,
                permissions: vec!["read_state".into()],
                ui_slots: vec!["sidebar".into()],
                file_count: 2,
                fingerprint: Some("abcd".into()),
                error: None,
            }],
        };
        apply_local_plugins(&device, initial.clone());

        let installed_ptr = device
            .get_installed_plugins()
            .as_any()
            .downcast_ref::<VecModel<InstalledPluginRow>>()
            .expect("installed VecModel") as *const _;
        let local_ptr = device
            .get_local_items()
            .as_any()
            .downcast_ref::<VecModel<LocalPluginRow>>()
            .expect("local VecModel") as *const _;

        let mut updated = initial;
        updated.items[0].enabled = true;
        apply_local_plugins(&device, updated);

        let installed_ptr_after = device
            .get_installed_plugins()
            .as_any()
            .downcast_ref::<VecModel<InstalledPluginRow>>()
            .expect("installed VecModel") as *const _;
        let local_ptr_after = device
            .get_local_items()
            .as_any()
            .downcast_ref::<VecModel<LocalPluginRow>>()
            .expect("local VecModel") as *const _;

        assert_eq!(installed_ptr, installed_ptr_after);
        assert_eq!(local_ptr, local_ptr_after);
        assert!(device.get_local_items().row_data(0).unwrap().enabled);
    }

    #[test]
    fn reentering_plugins_page_after_initial_load_does_not_refetch_or_flicker() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        let controls = test_controls();

        device.set_connected(true);
        device.set_page(Page::Plugins);
        controls.loaded_local.set(true);
        controls.loaded_settings.set(true);
        controls.was_connected.set(true);
        controls.entered_library.set(true);

        device.set_page(Page::Dashboard);
        controls.poll(&window);
        device.set_page(Page::Plugins);
        controls.poll(&window);

        assert!(controls.working.borrow()[LOCAL].is_none());
        assert!(controls.working.borrow()[REGISTRY].is_none());
        assert!(!device.get_local_busy());
        assert!(!device.get_registry_busy());
        assert!(device.get_local_status().is_empty());
        assert!(device.get_registry_status().is_empty());
    }

    #[test]
    fn local_allow_rollback_restores_switch_on_backend_error() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        let controls = test_controls();

        device.set_local_allowed(true);
        controls.local_allow_rollback.set(Some(false));
        let _ = controls.output.send(WorkerEvent::Finished(
            LOCAL,
            Box::new(Err("保存失败".into())),
        ));
        controls.drain(&window);

        assert!(!device.get_local_allowed());
        assert!(!device.get_local_busy());
        assert_eq!(device.get_local_status(), "保存失败");
    }
}
