use std::{
    cell::{Cell, RefCell},
    io,
    rc::{Rc, Weak as RcWeak},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use legion_app::{Client, IpcError, LocalPluginAction, config};
use legion_common::{
    game_scheduler::GameSchedulerPhase,
    plugin_discovery::{LocalPlugins, ScanResult, Settings},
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
    AppWindow, Device, InstalledPluginRow, LibraryPath, LocalPluginRow, Page, RegistryRow,
    ReleaseAction,
    bindings::{model, sync_model},
    game_scheduler_editor::status,
    window::hwnd,
};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const HOST_VERSION: u32 = legion_plugin_sdk::HOST_VERSION as u32;
const RELEASE: usize = 0;
const REGISTRY: usize = 1;
const LOCAL: usize = 2;
/// How often a running UI re-evaluates whether the automatic update interval has elapsed.
const AUTO_UPDATE_POLL_SECS: u64 = 10 * 60;

type Result = std::result::Result<Output, String>;

enum Job {
    Check { silent: bool },
    Download(Box<Update>),
    Launch(Arc<Mutex<PreparedInstaller>>),
    Catalog,
    Install(Arc<Catalog>, String),
    SetInstalledEnabled(String, bool),
    Uninstall(String),
    Grant(Vec<PluginGrant>),
    Local(LocalPluginAction),
}

/// One batched directory decision set for a single plugin, applied in one settings write.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PluginGrant {
    id: String,
    /// `(provider_id, path, approve)`; `approve == false` records a persistent rejection.
    choices: Vec<(String, String, bool)>,
}

struct GrantResult {
    id: String,
    approves: bool,
    result: std::result::Result<Settings, String>,
}

const CHOICE_SKIP: i32 = 0;
const CHOICE_APPROVE: i32 = 1;
const CHOICE_REJECT: i32 = 2;

enum Output {
    Update(Option<Update>),
    Prepared(PreparedInstaller),
    Launched,
    Catalog(Catalog),
    Installed { id: String, local: LocalPlugins },
    Granted(Vec<GrantResult>),
    Uninstalled { id: String, local: LocalPlugins },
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
                    if current.version.as_deref() != Some(&version) {
                        legion_update::install_plugin(&app_data::product_data()?, &package)?;
                        let _ = client.plugin_install_local(id.clone(), version).await?;
                    }
                    let local = client.local_plugins(LocalPluginAction::Status).await?;
                    Output::Installed { id, local }
                }
                Self::SetInstalledEnabled(id, enabled) => {
                    let client = Client::for_desktop(mock)?;
                    let local = client.set_installed_plugin_enabled(id, enabled).await?;
                    Output::Local(local)
                }
                Self::Uninstall(id) => {
                    let client = Client::for_desktop(mock)?;
                    let _ = client.plugin_uninstall(id.clone()).await?;
                    let local = client.local_plugins(LocalPluginAction::Status).await?;
                    Output::Uninstalled { id, local }
                }
                Self::Grant(grants) => {
                    let client = Client::for_desktop(mock)?;
                    let outcomes = save_grants(grants, async |grant| {
                        let mut settings =
                            client.plugin_discovery_settings(grant.id.clone()).await?;
                        for (provider, path, approve) in &grant.choices {
                            apply_root_choice(&mut settings, provider, path, *approve);
                        }
                        client
                            .replace_plugin_discovery_settings(
                                grant.id.clone(),
                                settings.revision,
                                settings,
                            )
                            .await
                    })
                    .await;
                    Output::Granted(outcomes)
                }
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
    working: RefCell<[Option<Work>; 3]>,
    entered_library: Cell<bool>,
    was_connected: Cell<bool>,
    loaded_local: Cell<bool>,
    local_allow_rollback: Cell<Option<bool>>,
    granting: Cell<bool>,
    /// 正在获取插件目录：失败时写入 `registry-catalog-error`，不写通用状态行。
    fetching_catalog: Cell<bool>,
    rescan_requested: Cell<bool>,
    update_timer: slint::Timer,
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
    fn start(
        &self,
        device: &Device,
        slot: usize,
        job: Job,
        feedback: Feedback,
        message: &str,
    ) -> bool {
        let mut working = self.working.borrow_mut();
        if working[slot].is_some() {
            return false;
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
            return false;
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
                _ => device.set_local_busy(true),
            }
        }
        true
    }

    fn message(&self, device: &Device, slot: usize, text: &str) {
        match slot {
            RELEASE => device.set_release_status(text.into()),
            REGISTRY => device.set_registry_status(text.into()),
            _ => device.set_local_status(text.into()),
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
        // Pick the jittered interval once per launch; re-rolling on every poll would bias
        // checks toward the shortest interval.
        let interval = config::jittered_update_interval(random_seed());
        let check = |force: bool| {
            let handle = window.as_weak();
            let control = Rc::downgrade(self);
            move || {
                if let (Some(window), Some(control)) = (handle.upgrade(), control.upgrade()) {
                    control.auto_check(&window.global::<Device>(), force, interval);
                }
            }
        };
        // Every launch checks once (still honouring the user's auto-check switch).
        slint::Timer::single_shot(Duration::from_secs(2), check(true));
        // Closing the window only hides it, so the UI can stay alive for days. Re-evaluate the
        // interval periodically instead of checking once per process start.
        self.update_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_secs(AUTO_UPDATE_POLL_SECS),
            check(false),
        );
    }

    fn auto_check(&self, device: &Device, force: bool, interval: u64) {
        if self.working.borrow()[RELEASE].is_some()
            || device.get_release_downloading()
            || device.get_release_prepared()
            || !config::auto_check_update()
            || !force
                && !config::should_auto_check_update(
                    config::auto_check_update(),
                    config::last_update_check_at(),
                    unix_secs(),
                    interval,
                )
        {
            return;
        }
        self.start(
            device,
            RELEASE,
            Job::Check { silent: true },
            Feedback::Quiet,
            "",
        );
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
                notes_available: legion_update::valid_notes_url(update.notes_url()),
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
        } else if ((connected && !was_connected) || (in_library && !was_in_library))
            && !self.loaded_local.get()
        {
            self.start(
                &device,
                LOCAL,
                Job::Local(LocalPluginAction::Status),
                Feedback::Quiet,
                "",
            );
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
                REGISTRY => {
                    device.set_registry_busy(false);
                    if self.fetching_catalog.take()
                        && let Err(error) = &result
                    {
                        device.set_registry_catalog_error(catalog_error_reason(error).into());
                        device.set_registry_catalog_error_detail(error.as_str().into());
                        continue;
                    }
                    if self.granting.take() {
                        device.set_library_grant_busy(false);
                        if let Err(error) = &result {
                            device.set_library_grant_error(format!("授权失败：{error}").into());
                            continue;
                        }
                    }
                }
                _ => device.set_local_busy(false),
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
                        .filter(|plugin| {
                            matches!(plugin.kind.as_str(), "plugin" | "game_discovery" | "event")
                        })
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
                    sync_registry_rows(&device, rows);
                    self.catalog.replace(Some(Arc::new(catalog)));
                }
                Ok(Output::Installed { id, local }) => {
                    self.loaded_local.set(true);
                    self.local_allow_rollback.set(None);
                    apply_local_plugins(&device, local);
                    self.message(
                        &device,
                        REGISTRY,
                        &format!("已安装 {id}，可在「已安装」中启用。"),
                    );
                }
                Ok(Output::Granted(outcomes)) => self.finish_grants(&device, outcomes),
                Ok(Output::Uninstalled { id, local }) => {
                    self.loaded_local.set(true);
                    self.local_allow_rollback.set(None);
                    apply_local_plugins(&device, local);
                    clear_scan_feedback(&device, &id);
                    self.message(&device, REGISTRY, &format!("已卸载 {id}。"));
                }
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

    fn finish_grants(&self, device: &Device, outcomes: Vec<GrantResult>) {
        let mut errors = Vec::new();
        let mut any_saved = false;
        for outcome in outcomes {
            match outcome.result {
                Ok(settings) => {
                    any_saved = true;
                    prune_pending(device, &outcome.id, &settings);
                    if outcome.approves {
                        self.rescan_requested.set(true);
                    }
                }
                Err(error) => errors.push(format!("{}：{error}", outcome.id)),
            }
        }
        if errors.is_empty() {
            device.set_library_grant_open(false);
            device.set_library_grant_error("".into());
            device.set_library_grant_followup(false);
        } else {
            let prefix = if any_saved {
                "部分授权失败"
            } else {
                "授权失败"
            };
            device.set_library_grant_error(format!("{prefix}：{}", errors.join("；")).into());
        }
    }

    /// The window forwards successful directory grants to the game editor's scan queue.
    pub(crate) fn take_rescan_request(&self) -> bool {
        self.rescan_requested.take()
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
        local_allow_rollback: Default::default(),
        granting: Default::default(),
        fetching_catalog: Default::default(),
        rescan_requested: Default::default(),
        update_timer: Default::default(),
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
            ReleaseAction::Catalog => {
                if control.start(&device, REGISTRY, Job::Catalog, Feedback::Busy, "") {
                    control.fetching_catalog.set(true);
                    device.set_registry_catalog_error("".into());
                    device.set_registry_catalog_error_detail("".into());
                }
            }
            ReleaseAction::LibraryRefresh => {
                control.start(
                    &device,
                    LOCAL,
                    Job::Local(LocalPluginAction::Status),
                    Feedback::Busy,
                    "",
                );
            }
            _ => {}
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
    device.on_plugin_matches(|query, text| plugin_matches(query.as_str(), text.as_str()));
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
                Some(row) if !row.consent_summary.is_empty() => {
                    format!("确认启用插件「{}」？\n\n{}", row.name, row.consent_summary)
                }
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
    let handle = window.as_weak();
    device.on_open_plugin_slot(move |_id| {
        if let Some(window) = handle.upgrade() {
            let device = window.global::<Device>();
            device.set_overlay_detail(false);
            device.set_game_tab(true);
            device.set_page(Page::Automation);
        }
    });
    bind_library_grant(window, &controls);
    controls
}

/// Wires the in-app directory grant dialog: rows are toggled locally, then every decision is
/// written in one batch and, when anything was approved, the scan reruns automatically.
fn bind_library_grant(window: &AppWindow, controls: &Rc<Controls>) {
    let device = window.global::<Device>();
    let view = window.as_weak();
    device.on_library_grant_choice(move |index, choice| {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        if device.get_library_grant_busy() {
            return;
        }
        let rows = device.get_library_pending();
        let Some(mut row) = usize::try_from(index).ok().and_then(|i| rows.row_data(i)) else {
            return;
        };
        if !(CHOICE_SKIP..=CHOICE_REJECT).contains(&choice) || row.choice == choice {
            return;
        }
        row.choice = choice;
        rows.set_row_data(index as usize, row);
        update_grant_counts(&device);
    });
    let view = window.as_weak();
    device.on_library_grant_all(move |approve| {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        if device.get_library_grant_busy() {
            return;
        }
        let rows = device.get_library_pending();
        let target = if approve { CHOICE_APPROVE } else { CHOICE_SKIP };
        for index in 0..rows.row_count() {
            if let Some(mut row) = rows.row_data(index)
                && row.choice != CHOICE_REJECT
                && row.choice != target
            {
                row.choice = target;
                rows.set_row_data(index, row);
            }
        }
        update_grant_counts(&device);
    });
    let view = window.as_weak();
    device.on_library_grant_close(move || {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        if device.get_library_grant_busy() {
            return;
        }
        device.set_library_grant_open(false);
        device.set_library_grant_followup(false);
        device.set_library_grant_error("".into());
    });
    let control = controls.clone();
    let view = window.as_weak();
    device.on_library_grant_submit(move || {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        if device.get_library_grant_busy() || !device.get_connected() {
            return;
        }
        let grants = collect_grants(device.get_library_pending().iter());
        if grants.is_empty() {
            return;
        }
        device.set_library_grant_error("".into());
        if control.start(&device, REGISTRY, Job::Grant(grants), Feedback::Quiet, "") {
            control.granting.set(true);
            device.set_library_grant_busy(true);
        } else {
            device.set_library_grant_error("插件服务正忙，请稍后再试。".into());
        }
    });
}

fn collect_grants(rows: impl Iterator<Item = LibraryPath>) -> Vec<PluginGrant> {
    let mut grants: Vec<PluginGrant> = Vec::new();
    for row in rows {
        let approve = match row.choice {
            CHOICE_APPROVE => true,
            CHOICE_REJECT => false,
            _ => continue,
        };
        if row.plugin.is_empty() || row.source.is_empty() || row.path.is_empty() {
            continue;
        }
        let choice = (row.source.to_string(), row.path.to_string(), approve);
        match grants
            .iter_mut()
            .find(|grant| grant.id == row.plugin.as_str())
        {
            Some(grant) => grant.choices.push(choice),
            None => grants.push(PluginGrant {
                id: row.plugin.to_string(),
                choices: vec![choice],
            }),
        }
    }
    grants
}

/// Each plugin has its own settings revision and write. Preserve every result and continue
/// processing other plugins even when one write fails.
async fn save_grants(
    grants: Vec<PluginGrant>,
    mut save: impl AsyncFnMut(&PluginGrant) -> std::result::Result<Settings, IpcError>,
) -> Vec<GrantResult> {
    let mut outcomes = Vec::with_capacity(grants.len());
    for grant in grants {
        let result = save(&grant).await.map_err(|error| error.to_string());
        outcomes.push(GrantResult {
            id: grant.id,
            approves: grant.choices.iter().any(|(_, _, approve)| *approve),
            result,
        });
    }
    outcomes
}

fn apply_root_choice(settings: &mut Settings, provider: &str, path: &str, approve: bool) {
    for roots in [&mut settings.approved_roots, &mut settings.rejected_roots] {
        roots
            .entry(provider.to_owned())
            .or_default()
            .retain(|entry| !entry.eq_ignore_ascii_case(path));
    }
    let target = if approve {
        &mut settings.approved_roots
    } else {
        &mut settings.rejected_roots
    };
    target
        .entry(provider.to_owned())
        .or_default()
        .push(path.to_owned());
}

fn update_grant_counts(device: &Device) {
    let (mut approved, mut rejected) = (0, 0);
    for row in device.get_library_pending().iter() {
        match row.choice {
            CHOICE_APPROVE => approved += 1,
            CHOICE_REJECT => rejected += 1,
            _ => {}
        }
    }
    device.set_library_grant_approved(approved);
    device.set_library_grant_rejected(rejected);
    if device.get_library_pending().row_count() == 0 {
        device.set_library_grant_open(false);
        device.set_library_grant_followup(false);
    }
}

/// Drops pending rows that the saved settings now approve or reject.
fn prune_pending(device: &Device, id: &str, settings: &Settings) {
    let remaining = device
        .get_library_pending()
        .iter()
        .filter(|row| {
            if row.plugin != id {
                return true;
            }
            let provider_id = row.source.as_str();
            [&settings.approved_roots, &settings.rejected_roots]
                .iter()
                .all(|roots| {
                    roots.get(provider_id).is_none_or(|paths| {
                        !paths
                            .iter()
                            .any(|path| path.eq_ignore_ascii_case(row.path.as_str()))
                    })
                })
        })
        .collect::<Vec<_>>();
    sync_model(&device.get_library_pending(), remaining, |next| {
        device.set_library_pending(next)
    });
    update_grant_counts(device);
}

/// A per-process random number from the std hasher's OS-seeded keys (no extra dependency).
fn random_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(unix_secs());
    hasher.finish()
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

fn open_release_notes(window: &AppWindow, url: &str) -> io::Result<()> {
    if !legion_update::valid_notes_url(url) {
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

fn clear_scan_feedback(device: &Device, id: &str) {
    let remaining = device
        .get_library_pending()
        .iter()
        .filter(|row| row.plugin != id)
        .collect::<Vec<_>>();
    let had_pending = remaining.len() != device.get_library_pending().row_count();
    sync_model(&device.get_library_pending(), remaining, |next| {
        device.set_library_pending(next)
    });
    update_grant_counts(device);
    if had_pending && device.get_library_pending().row_count() == 0 {
        device.set_library_scan_status("".into());
        device.set_library_errors(model(Vec::new()));
    }
}

fn registry_plugin_name(device: &Device, id: &str) -> Option<String> {
    device
        .get_registry_items()
        .iter()
        .find(|item| item.id.as_str() == id && !item.name.is_empty())
        .map(|item| item.name.to_string())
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
                .or_else(|| registry_plugin_name(device, &item.id))
                .unwrap_or_else(|| item.id.clone());
            let slot_hint = format_slot_hint(&item.kind, &item.ui_slots);
            let (has_action, action_label, sidebar_view_id) =
                resolve_plugin_action(&item.id, &item.kind, &slot_hint, &nav_items);
            let consent_summary = format_consent_summary(
                &item.permissions,
                &item.registry_hints,
                &item.well_known_roots,
            );
            InstalledPluginRow {
                id: item.id.into(),
                name: display_name.into(),
                version: item.version.into(),
                kind: item.kind.as_str().into(),
                trust: trust_label(&item.trust_tier).into(),
                permissions: format_permissions(&item.permissions).into(),
                consent_summary: consent_summary.into(),
                slot_hint: slot_hint.into(),
                enabled: item.enabled,
                has_action,
                action_label: action_label.into(),
                sidebar_view_id: sidebar_view_id.into(),
                error: item.error.unwrap_or_default().into(),
            }
        })
        .collect();
    let items: Vec<LocalPluginRow> = status
        .items
        .into_iter()
        .map(|item| {
            let kind = if item.kind.is_empty() {
                "plugin".to_string()
            } else {
                item.kind
            };
            let display_name = item.name.unwrap_or_else(|| item.id.clone());
            let slot_hint = format_slot_hint(&kind, &item.ui_slots);
            let (has_action, action_label, sidebar_view_id) =
                resolve_plugin_action(&item.id, &kind, &slot_hint, &nav_items);
            let consent_summary = format_consent_summary(
                &item.permissions,
                &item.registry_hints,
                &item.well_known_roots,
            );
            LocalPluginRow {
                id: item.id.into(),
                name: display_name.into(),
                kind: kind.as_str().into(),
                version: item.version.into(),
                permissions: format_permissions(&item.permissions).into(),
                consent_summary: consent_summary.into(),
                slot_hint: slot_hint.into(),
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
    sync_registry_rows(device, updated);
}

/// 原地同步插件市场列表，并刷新「可更新」数量。
fn sync_registry_rows(device: &Device, rows: Vec<RegistryRow>) {
    let updates = rows
        .iter()
        .filter(|row| !row.installed_version.is_empty() && row.installed_version != row.version)
        .count();
    sync_model(&device.get_registry_items(), rows, |next| {
        device.set_registry_items(next)
    });
    device.set_plugin_update_count(i32::try_from(updates).unwrap_or(i32::MAX));
}

/// 把获取插件目录的常见错误换成一句中文；原文另放在详情里。
fn catalog_error_reason(error: &str) -> &'static str {
    let lower = error.to_lowercase();
    if lower.contains("public key") || lower.contains("signature") {
        "插件目录的签名校验没通过。"
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "连接插件仓库超时，请稍后重试。"
    } else if lower.contains("dns")
        || lower.contains("connect")
        || lower.contains("network")
        || lower.contains("resolve")
    {
        "连不上插件仓库，请检查网络。"
    } else {
        "没能获取插件目录。"
    }
}

/// 插件页搜索：空查询全部匹配，否则做不区分大小写的包含匹配。
pub(crate) fn plugin_matches(query: &str, text: &str) -> bool {
    let query = query.trim();
    query.is_empty() || text.to_lowercase().contains(&query.to_lowercase())
}

pub(crate) fn refresh_action_links(device: &Device) {
    let nav_items: Vec<_> = device.get_plugin_nav_items().iter().collect();
    let installed: Vec<InstalledPluginRow> = device
        .get_installed_plugins()
        .iter()
        .map(|mut row| {
            let (has_action, action_label, sidebar_view_id) = resolve_plugin_action(
                row.id.as_str(),
                row.kind.as_str(),
                row.slot_hint.as_str(),
                &nav_items,
            );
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
            let (has_action, action_label, sidebar_view_id) = resolve_plugin_action(
                row.id.as_str(),
                row.kind.as_str(),
                row.slot_hint.as_str(),
                &nav_items,
            );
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
    slot_hint: &str,
    nav_items: &[crate::PluginNavItem],
) -> (bool, &'static str, String) {
    if let Some(nav) = nav_items.iter().find(|item| item.plugin_id.as_str() == id) {
        return (true, "打开扩展页", nav.view_id.to_string());
    }
    if kind == "game_discovery" || slot_hint.contains("游戏自动调度") {
        return (true, "前往游戏调度", String::new());
    }
    (false, "", String::new())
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
        "event" | "plugin" => "侧边栏 / 页面扩展或后台规则",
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

fn format_consent_summary(
    permissions: &[String],
    registry_hints: &[String],
    well_known_roots: &[String],
) -> String {
    let mut sections = vec![format_permissions(permissions)];
    if !registry_hints.is_empty() {
        let list = registry_hints
            .iter()
            .map(|hint| format!("  • {hint}"))
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(format!("只读注册表键：\n{list}"));
    }
    if !well_known_roots.is_empty() {
        let list = well_known_roots
            .iter()
            .map(|root| format!("  • {root}"))
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(format!("预设只读目录：\n{list}"));
    }
    sections.join("\n\n")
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
            "automation" => "自动化调度",
            "game_scheduler.discovery" => "自动化调度 → 游戏自动调度（扫描并保存）",
            other => other,
        })
        .collect();
    labels.join("、")
}

pub(crate) fn show_scan_details(device: &Device, report: &ScanResult) {
    let errors = report
        .errors
        .iter()
        .map(|issue| {
            let provider = if issue.provider_label.is_empty() {
                issue.provider_id.as_str()
            } else {
                issue.provider_label.as_str()
            };
            format!("{} · {}：{}", issue.plugin_id, provider, issue.message).into()
        })
        .collect();
    sync_model(&device.get_library_errors(), errors, |next| {
        device.set_library_errors(next)
    });
    let previous = device.get_library_pending().iter().collect::<Vec<_>>();
    let same = |a: &LibraryPath, plugin: &str, source: &str, path: &str| {
        a.plugin == plugin && a.source == source && a.path.eq_ignore_ascii_case(path)
    };
    let mut fresh = false;
    let pending = report
        .pending_paths
        .iter()
        .map(|item| {
            let provider = if item.provider_label.is_empty() {
                item.provider_id.as_str()
            } else {
                item.provider_label.as_str()
            };
            let earlier = previous
                .iter()
                .find(|row| same(row, &item.plugin_id, &item.provider_id, &item.path));
            fresh |= earlier.is_none();
            LibraryPath {
                plugin: item.plugin_id.as_str().into(),
                source: item.provider_id.as_str().into(),
                label: plugin_display_name(device, &item.plugin_id).into(),
                provider: provider.into(),
                path: item.path.as_str().into(),
                // Keep the user's earlier pick for rows they already saw; new rows start selected.
                choice: earlier.map_or(CHOICE_APPROVE, |row| row.choice),
            }
        })
        .collect::<Vec<_>>();
    let any = !pending.is_empty();
    sync_model(&device.get_library_pending(), pending, |next| {
        device.set_library_pending(next)
    });
    update_grant_counts(device);
    if any && fresh {
        if !device.get_library_grant_open() {
            device.set_library_grant_error("".into());
        }
        device.set_library_grant_open(true);
    } else if !device.get_library_grant_open() {
        device.set_library_grant_followup(false);
    }
}

fn plugin_display_name(device: &Device, id: &str) -> String {
    device
        .get_installed_plugins()
        .iter()
        .find(|row| row.id.as_str() == id && !row.name.is_empty())
        .map(|row| row.name.to_string())
        .or_else(|| registry_plugin_name(device, id))
        .unwrap_or_else(|| id.to_owned())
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

pub(crate) fn pick_directory(window: &AppWindow) -> Option<String> {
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
            local_allow_rollback: Default::default(),
            granting: Default::default(),
            fetching_catalog: Default::default(),
            rescan_requested: Default::default(),
            update_timer: Default::default(),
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
                registry_hints: Vec::new(),
                well_known_roots: Vec::new(),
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
                registry_hints: Vec::new(),
                well_known_roots: Vec::new(),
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

    #[test]
    fn apply_local_plugins_builds_consolidated_consent_and_generic_actions() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();

        let status = LocalPlugins {
            allowed: true,
            installed: vec![InstalledPlugin {
                id: "community-finder".into(),
                kind: "plugin".into(),
                name: Some("社区发现器".into()),
                version: "1.0.0".into(),
                trust_tier: "community".into(),
                enabled: true,
                permissions: vec!["game_discovery_read".into()],
                registry_hints: vec![r"HKLM\SOFTWARE\GOG.com\Games [path]（枚举子键）".into()],
                well_known_roots: vec![r"%ProgramData%\GOG.com\Galaxy".into()],
                ui_slots: vec!["game_scheduler.discovery".into()],
                error: None,
            }],
            items: vec![LocalPlugin {
                id: "local-finder".into(),
                kind: "game_discovery".into(),
                name: None,
                version: "0.2.0".into(),
                enabled: true,
                permissions: vec!["game_discovery_read".into()],
                registry_hints: Vec::new(),
                well_known_roots: Vec::new(),
                ui_slots: vec!["game_scheduler.discovery".into()],
                file_count: 2,
                fingerprint: Some("abcd".into()),
                error: None,
            }],
        };
        apply_local_plugins(&device, status);

        let installed = device.get_installed_plugins().row_data(0).unwrap();
        assert_eq!(installed.name, "社区发现器");
        assert!(installed.has_action);
        assert_eq!(installed.action_label, "前往游戏调度");
        assert!(
            installed
                .consent_summary
                .contains(r"HKLM\SOFTWARE\GOG.com\Games")
        );
        assert!(
            installed
                .consent_summary
                .contains(r"%ProgramData%\GOG.com\Galaxy")
        );

        let local = device.get_local_items().row_data(0).unwrap();
        assert_eq!(local.name, "local-finder");
        assert!(local.has_action);
        assert_eq!(local.action_label, "前往游戏调度");
    }

    fn pending(
        plugin: &str,
        provider: &str,
        path: &str,
    ) -> legion_common::plugin_discovery::PendingPath {
        legion_common::plugin_discovery::PendingPath {
            plugin_id: plugin.into(),
            provider_id: provider.into(),
            provider_label: provider.to_uppercase(),
            path: path.into(),
        }
    }

    #[test]
    fn scan_opens_grant_dialog_once_for_new_directories_and_keeps_choices() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        let report = ScanResult {
            pending_paths: vec![
                pending("scanner", "steam", r"C:\Steam"),
                pending("scanner", "epic", r"D:\Epic\Game"),
            ],
            ..Default::default()
        };
        show_scan_details(&device, &report);
        assert!(device.get_library_grant_open());
        assert_eq!(device.get_library_grant_approved(), 2);
        let row = device.get_library_pending().row_data(0).unwrap();
        assert_eq!(row.provider, "STEAM");
        assert_eq!(row.label, "scanner");

        // The user unticks one row and closes the dialog: the same scan result must not
        // pop the dialog again, and the earlier choice survives.
        let rows = device.get_library_pending();
        let mut first = rows.row_data(0).unwrap();
        first.choice = CHOICE_SKIP;
        rows.set_row_data(0, first);
        device.set_library_grant_open(false);
        show_scan_details(&device, &report);
        assert!(!device.get_library_grant_open());
        assert_eq!(
            device.get_library_pending().row_data(0).unwrap().choice,
            CHOICE_SKIP
        );
        assert_eq!(device.get_library_grant_approved(), 1);

        // A nested directory found after granting reopens it.
        let mut next = report.clone();
        next.pending_paths
            .push(pending("scanner", "steam", r"E:\SteamLibrary"));
        show_scan_details(&device, &next);
        assert!(device.get_library_grant_open());
    }

    #[test]
    fn grants_batch_per_plugin_and_skip_undecided_rows() {
        let row = |plugin: &str, source: &str, path: &str, choice| LibraryPath {
            plugin: plugin.into(),
            source: source.into(),
            label: plugin.into(),
            provider: source.into(),
            path: path.into(),
            choice,
        };
        let grants = collect_grants(
            [
                row("a", "steam", r"C:\Steam", CHOICE_APPROVE),
                row("b", "gog", r"D:\GOG", CHOICE_REJECT),
                row("a", "steam", r"E:\Lib", CHOICE_SKIP),
                row("a", "epic", r"F:\Epic", CHOICE_APPROVE),
            ]
            .into_iter(),
        );
        assert_eq!(
            grants,
            vec![
                PluginGrant {
                    id: "a".into(),
                    choices: vec![
                        ("steam".into(), r"C:\Steam".into(), true),
                        ("epic".into(), r"F:\Epic".into(), true),
                    ],
                },
                PluginGrant {
                    id: "b".into(),
                    choices: vec![("gog".into(), r"D:\GOG".into(), false)],
                },
            ]
        );

        let mut settings = Settings::default();
        settings
            .rejected_roots
            .insert("steam".into(), vec![r"c:\steam".into()]);
        apply_root_choice(&mut settings, "steam", r"C:\Steam", true);
        assert_eq!(
            settings.approved_roots["steam"],
            vec![r"C:\Steam".to_string()]
        );
        assert!(settings.rejected_roots["steam"].is_empty());
    }

    #[test]
    fn grants_keep_each_plugins_result_when_another_plugin_fails() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        let controls = test_controls();
        let path = r"D:\Games";
        let report = ScanResult {
            pending_paths: vec![
                pending("first-finder", "library", path),
                pending("other-finder", "library", path),
                pending("last-finder", "library", path),
            ],
            ..Default::default()
        };
        show_scan_details(&device, &report);
        let rows = device.get_library_pending();
        let mut last = rows.row_data(2).unwrap();
        last.choice = CHOICE_REJECT;
        rows.set_row_data(2, last);
        update_grant_counts(&device);

        let mut attempted = Vec::new();
        let outcomes = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(save_grants(collect_grants(rows.iter()), async |grant| {
                attempted.push(grant.id.clone());
                if grant.id == "other-finder" {
                    return Err(IpcError::Api(legion_app::ApiError::PluginSettingsChanged));
                }
                let mut settings = Settings::default();
                for (provider, path, approval) in &grant.choices {
                    apply_root_choice(&mut settings, provider, path, *approval);
                }
                Ok(settings)
            }));
        assert_eq!(attempted, ["first-finder", "other-finder", "last-finder"]);

        controls.granting.set(true);
        device.set_library_grant_busy(true);
        let _ = controls.output.send(WorkerEvent::Finished(
            REGISTRY,
            Box::new(Ok(Output::Granted(outcomes))),
        ));
        controls.drain(&window);

        assert!(!device.get_library_grant_busy());
        assert!(device.get_library_grant_open());
        assert_eq!(device.get_library_pending(), rows);
        assert_eq!(rows.row_count(), 1);
        let failed = rows.row_data(0).unwrap();
        assert_eq!(failed.plugin, "other-finder");
        assert_eq!(failed.choice, CHOICE_APPROVE);
        assert_eq!(device.get_library_grant_approved(), 1);
        assert_eq!(device.get_library_grant_rejected(), 0);
        assert!(device.get_library_grant_error().contains("other-finder"));
        assert!(controls.take_rescan_request());
        assert!(!controls.take_rescan_request());

        // A follow-up scan may discover new directories while the failed grant is still open.
        // Keep the failed choice and its error available for retry.
        show_scan_details(
            &device,
            &ScanResult {
                pending_paths: vec![
                    pending("other-finder", "library", path),
                    pending("first-finder", "library", r"E:\NewLibrary"),
                ],
                ..Default::default()
            },
        );
        assert_eq!(rows.row_data(0).unwrap(), failed);
        assert_eq!(rows.row_count(), 2);
        assert!(device.get_library_grant_error().contains("other-finder"));
    }

    #[test]
    fn failed_approvals_and_successful_rejections_do_not_request_a_rescan() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        let controls = test_controls();
        let path = r"D:\Games";
        show_scan_details(
            &device,
            &ScanResult {
                pending_paths: vec![
                    pending("approved-finder", "library", path),
                    pending("rejected-finder", "library", path),
                ],
                ..Default::default()
            },
        );
        let mut settings = Settings::default();
        apply_root_choice(&mut settings, "library", path, false);
        controls.finish_grants(
            &device,
            vec![
                GrantResult {
                    id: "approved-finder".into(),
                    approves: true,
                    result: Err("save failed".into()),
                },
                GrantResult {
                    id: "rejected-finder".into(),
                    approves: false,
                    result: Ok(settings),
                },
            ],
        );
        assert!(!controls.take_rescan_request());
        assert_eq!(device.get_library_pending().row_count(), 1);
        assert_eq!(
            device.get_library_pending().row_data(0).unwrap().plugin,
            "approved-finder"
        );
        assert!(device.get_library_grant_error().contains("save failed"));
    }
}
