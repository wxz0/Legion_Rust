use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    io,
    rc::{Rc, Weak as RcWeak},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use legion_app::{Client, IpcError, LocalPluginAction, config};
use legion_common::{
    game_scheduler::GameSchedulerPhase,
    plugin_discovery::{
        InstalledPlugin, LocalPlugin, LocalPlugins, PluginBatchInstallResult, PluginVersionRef,
        ScanResult, Settings,
    },
};
use legion_hal::backends::app_data;
use legion_trust::Version;
use legion_update::{Catalog, Downloads, PluginRelease, PreparedInstaller, Update};
use slint::{ComponentHandle, Model, Timer, TimerMode, Weak};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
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
    AppWindow, Device, InstalledPluginRow, LibraryPath, LocalPluginRow, Page, PluginControlItem,
    PluginNavItem, PluginSectionItem, RegistryRow, ReleaseAction,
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
const PLUGIN_DOWNLOADS: usize = 2;
const PLUGIN_ACTIVATION_LIMIT: usize = 16;

type Result = std::result::Result<Output, String>;
type PluginResult<T> = std::result::Result<T, String>;

enum Job {
    Check { silent: bool },
    Download(Box<Update>),
    Launch(Arc<Mutex<PreparedInstaller>>),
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
    Granted(Vec<GrantResult>),
    Uninstalled(String),
    Local(LocalPlugins),
}

enum WorkerEvent {
    Progress(usize, usize),
    Finished(usize, Box<Result>),
    CachedCatalog(Catalog),
    CatalogFinished(PluginResult<Catalog>),
    Plugin(PluginEvent),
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
                Self::SetInstalledEnabled(id, enabled) => {
                    let client = Client::for_desktop(mock)?;
                    let local = client.set_installed_plugin_enabled(id, enabled).await?;
                    Output::Local(local)
                }
                Self::Uninstall(id) => {
                    let client = Client::for_desktop(mock)?;
                    let _ = client.plugin_uninstall(id.clone()).await?;
                    Output::Uninstalled(id)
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
    plugin_update_queue: RefCell<PluginUpdateQueue>,
    plugin_check: RefCell<PluginCheck>,
    working: RefCell<[Option<Work>; 3]>,
    entered_library: Cell<bool>,
    was_on_plugins_page: Cell<bool>,
    was_connected: Cell<bool>,
    loaded_local: Cell<bool>,
    local_allow_rollback: Cell<Option<bool>>,
    granting: Cell<bool>,
    rescan_requested: Cell<bool>,
    update_timer: slint::Timer,
    output: mpsc::Sender<WorkerEvent>,
    incoming: mpsc::Receiver<WorkerEvent>,
}

struct Work {
    cancel: Option<oneshot::Sender<()>>,
    plugin_ids: Vec<String>,
    installed_revision: u64,
}

#[derive(Default)]
struct PluginCheck {
    due: bool,
    running: bool,
    manual: bool,
    failures: u8,
    retry_at: Option<Instant>,
    last_success: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
enum CheckReadiness {
    Skip,
    Wait,
    Start,
}

fn plugin_check_readiness(enabled: bool, installed: Option<bool>, ready: bool) -> CheckReadiness {
    match (enabled, installed, ready) {
        (false, _, _) | (_, Some(false), _) => CheckReadiness::Skip,
        (true, Some(true), true) => CheckReadiness::Start,
        _ => CheckReadiness::Wait,
    }
}

impl PluginCheck {
    fn back_off(&mut self, now: Instant) {
        self.failures = (self.failures + 1).min(3);
        self.retry_at = Some(now + Duration::from_secs((15 * 60) << (self.failures - 1)));
    }
}

struct PluginCandidate<'a> {
    release: &'a PluginRelease,
    scope_changes: String,
    skipped: bool,
}

fn newer_plugin_version(candidate: &str, current: &str) -> bool {
    Version::parse(candidate)
        .ok()
        .zip(Version::parse(current).ok())
        .is_some_and(|(candidate, current)| candidate.cmp_precedence(&current).is_gt())
}

fn plugin_scope_changes(
    installed: &InstalledPlugin,
    kind: &str,
    permissions: &[String],
    slots: &[String],
) -> String {
    let mut changes = Vec::new();
    let added: Vec<_> = permissions
        .iter()
        .filter(|permission| !installed.permissions.contains(permission))
        .map(|permission| permission_label(permission))
        .collect();
    if !added.is_empty() {
        changes.push(format!("新增权限：{}", added.join("、")));
    }
    if installed.kind != kind {
        changes.push(format!("插件类型变更：{} → {kind}", installed.kind));
    }
    let added: Vec<_> = slots
        .iter()
        .filter(|slot| !installed.ui_slots.contains(slot))
        .map(String::as_str)
        .collect();
    if !added.is_empty() {
        changes.push(format!("新增界面槽位：{}", added.join("、")));
    }
    changes.join("；")
}

fn plugin_game_active(device: &Device) -> bool {
    let game = device.get_game_live();
    game.active
        || game.games.row_count() > 0
        || game.phase == "游戏中"
        || game.phase.starts_with("等待恢复")
}

#[derive(Default, PartialEq, Eq)]
struct PluginGuards {
    connected: bool,
    game: bool,
    view: Option<String>,
}

impl PluginGuards {
    fn from_device(device: &Device) -> Self {
        Self {
            connected: device.get_connected(),
            game: plugin_game_active(device),
            view: (device.get_page() == Page::PluginView)
                .then(|| device.get_active_plugin_id().to_string()),
        }
    }
}

enum PluginTaskState {
    Queued,
    Downloading(oneshot::Sender<()>),
    Staging,
    Cancelling,
    Staged,
    Activating,
    Failed(String),
}

struct PluginTask {
    target: PluginVersionRef,
    catalog: Option<Arc<Catalog>>,
    batch: bool,
    apply_now: bool,
    progress: (usize, usize),
    state: PluginTaskState,
}

impl PluginTask {
    fn new(target: PluginVersionRef, catalog: Option<Arc<Catalog>>, batch: bool) -> Self {
        Self {
            target,
            catalog,
            batch,
            apply_now: false,
            progress: (0, 0),
            state: PluginTaskState::Queued,
        }
    }

    fn active(&self) -> bool {
        !matches!(self.state, PluginTaskState::Failed(_))
    }

    fn busy(&self) -> bool {
        matches!(
            self.state,
            PluginTaskState::Downloading(_)
                | PluginTaskState::Staging
                | PluginTaskState::Cancelling
                | PluginTaskState::Activating
        )
    }

    fn view_blocked(&self, guards: &PluginGuards) -> bool {
        !self.apply_now && guards.view.as_deref() == Some(&self.target.id)
    }

    fn waiting_for_stage(&self) -> bool {
        self.catalog.is_some()
            && matches!(
                self.state,
                PluginTaskState::Queued
                    | PluginTaskState::Downloading(_)
                    | PluginTaskState::Staging
            )
    }

    fn waiting_for_game(&self) -> bool {
        matches!(
            self.state,
            PluginTaskState::Queued | PluginTaskState::Staged
        )
    }

    fn label(&self, guards: &PluginGuards) -> &'static str {
        match self.state {
            PluginTaskState::Staged if self.view_blocked(guards) => "pending-activation",
            _ if guards.game && self.waiting_for_game() => "paused-game",
            PluginTaskState::Queued | PluginTaskState::Staged => "queued",
            PluginTaskState::Downloading(_) => "downloading",
            PluginTaskState::Staging | PluginTaskState::Cancelling => "staging",
            PluginTaskState::Activating => "activating",
            PluginTaskState::Failed(_) => "failed",
        }
    }
}

#[derive(Default)]
struct PluginBatch {
    total: i32,
    done: i32,
    failed: i32,
    cancelled: i32,
    summary_cleared: bool,
}

impl PluginBatch {
    fn render(&self, device: &Device, running: bool, paused: bool) {
        device.set_plugin_batch_running(running);
        device.set_plugin_batch_done(self.done);
        device.set_plugin_batch_total(self.total);
        device.set_plugin_batch_failed(self.failed);
        device.set_plugin_batch_paused_game(paused);
        let summary = if running || self.total == 0 || self.summary_cleared {
            String::new()
        } else {
            let updated = self.done - self.failed - self.cancelled;
            let mut summary = format!("已更新 {updated} 个插件");
            if self.failed > 0 {
                summary = format!("已更新 {updated} 个，{} 个失败", self.failed);
            }
            if self.cancelled > 0 {
                summary.push_str(&format!("，{} 个已取消", self.cancelled));
            }
            summary
        };
        device.set_plugin_batch_summary(summary.into());
    }
}

struct PluginUpdateQueue {
    installed: BTreeMap<String, InstalledPlugin>,
    installed_revision: u64,
    skipped: BTreeMap<String, String>,
    notices: BTreeMap<String, String>,
    tasks: Vec<PluginTask>,
    permits: Arc<Semaphore>,
    guards: PluginGuards,
    batch: PluginBatch,
}

impl Default for PluginUpdateQueue {
    fn default() -> Self {
        Self {
            installed: BTreeMap::new(),
            installed_revision: 0,
            skipped: BTreeMap::new(),
            notices: BTreeMap::new(),
            tasks: Vec::new(),
            permits: Arc::new(Semaphore::new(PLUGIN_DOWNLOADS)),
            guards: PluginGuards::default(),
            batch: PluginBatch::default(),
        }
    }
}

impl PluginUpdateQueue {
    fn candidate<'a>(&self, catalog: &'a Catalog, id: &str) -> Option<PluginCandidate<'a>> {
        let installed = self.installed.get(id)?;
        let (plugin, release) = catalog.compatible(id, HOST_VERSION, APP_VERSION)?;
        newer_plugin_version(&release.version, &installed.version).then(|| PluginCandidate {
            release,
            scope_changes: plugin_scope_changes(
                installed,
                &plugin.kind,
                &release.declared_permissions,
                &release.ui_slots,
            ),
            skipped: config::is_plugin_version_skipped(id, &release.version, &self.skipped),
        })
    }

    fn task_index(&self, id: &str) -> Option<usize> {
        self.tasks.iter().position(|task| task.target.id == id)
    }

    fn has_active(&self, id: &str) -> bool {
        self.task_index(id)
            .is_some_and(|index| self.tasks[index].active())
    }

    fn enqueue(&mut self, task: PluginTask) -> bool {
        if let Some(index) = self.task_index(&task.target.id) {
            if self.tasks[index].active() {
                return false;
            }
            self.tasks.remove(index);
        }
        self.notices.remove(&task.target.id);
        self.tasks.push(task);
        true
    }

    fn enqueue_batch(&mut self, catalog: &Arc<Catalog>, locked: &[String], retry: bool) -> bool {
        if self.batch_running() {
            return false;
        }
        let targets: Vec<_> = self
            .installed
            .keys()
            .filter(|id| !locked.contains(id) && !self.has_active(id))
            .filter_map(|id| {
                let candidate = self.candidate(catalog, id)?;
                if candidate.skipped || !candidate.scope_changes.is_empty() {
                    return None;
                }
                let version = &candidate.release.version;
                if retry
                    && !self.task_index(id).is_some_and(|index| {
                        let task = &self.tasks[index];
                        task.batch && !task.active() && &task.target.version == version
                    })
                {
                    return None;
                }
                Some(PluginVersionRef {
                    id: id.clone(),
                    version: version.clone(),
                    approve_scope: false,
                })
            })
            .collect();
        if targets.is_empty() {
            return false;
        }
        for task in &mut self.tasks {
            task.batch = false;
        }
        self.batch = PluginBatch {
            total: targets.len() as i32,
            ..Default::default()
        };
        for target in targets {
            self.enqueue(PluginTask::new(target, Some(catalog.clone()), true));
        }
        true
    }

    fn batch_running(&self) -> bool {
        self.tasks.iter().any(|task| task.batch && task.active())
    }

    fn next_download(
        &mut self,
    ) -> Option<(
        Arc<Catalog>,
        String,
        oneshot::Receiver<()>,
        OwnedSemaphorePermit,
    )> {
        if self.guards.game || !self.guards.connected {
            return None;
        }
        let task = self.tasks.iter_mut().find(|task| {
            task.waiting_for_stage() && matches!(task.state, PluginTaskState::Queued)
        })?;
        let permit = self.permits.clone().try_acquire_owned().ok()?;
        let (stop, cancelled) = oneshot::channel();
        task.state = PluginTaskState::Downloading(stop);
        Some((
            task.catalog.as_ref()?.clone(),
            task.target.id.clone(),
            cancelled,
            permit,
        ))
    }

    fn next_activation(&mut self) -> Option<PluginActivation> {
        if self.guards.game
            || !self.guards.connected
            || self
                .tasks
                .iter()
                .any(|task| matches!(task.state, PluginTaskState::Activating))
        {
            return None;
        }
        let ready = |task: &&PluginTask| {
            matches!(task.state, PluginTaskState::Staged) && !task.view_blocked(&self.guards)
        };
        let staged = self
            .tasks
            .iter()
            .filter(ready)
            .take(PLUGIN_ACTIVATION_LIMIT)
            .count();
        // Wait for a batch's downloads to coalesce, unless one IPC chunk is already full.
        let flush_batch = staged == PLUGIN_ACTIVATION_LIMIT
            || !self
                .tasks
                .iter()
                .any(|task| task.batch && task.waiting_for_stage());
        let guards = &self.guards;
        let mut items = Vec::new();
        for task in &mut self.tasks {
            if matches!(task.state, PluginTaskState::Staged)
                && (!task.batch || flush_batch || task.apply_now)
                && !task.view_blocked(guards)
            {
                task.state = PluginTaskState::Activating;
                items.push(task.target.clone());
                if items.len() == PLUGIN_ACTIVATION_LIMIT {
                    break;
                }
            }
        }
        if !items.is_empty() {
            return Some(PluginActivation::Install(items));
        }
        let rollback = self
            .tasks
            .iter_mut()
            .find(|task| task.catalog.is_none() && matches!(task.state, PluginTaskState::Queued))?;
        rollback.state = PluginTaskState::Activating;
        Some(PluginActivation::Rollback(rollback.target.clone()))
    }

    fn finish(&mut self, index: usize, result: PluginResult<()>) {
        let task = &mut self.tasks[index];
        if task.batch {
            self.batch.done += 1;
            self.batch.failed += i32::from(result.is_err());
        }
        match result {
            Ok(()) => {
                self.tasks.remove(index);
            }
            Err(error) => task.state = PluginTaskState::Failed(error),
        }
    }

    fn cancel(&mut self, index: usize) {
        let task = &mut self.tasks[index];
        if !task.active()
            || matches!(
                task.state,
                PluginTaskState::Activating | PluginTaskState::Cancelling
            )
        {
            return;
        }
        match std::mem::replace(&mut task.state, PluginTaskState::Cancelling) {
            PluginTaskState::Downloading(stop) => {
                let _ = stop.send(());
            }
            PluginTaskState::Staging => {}
            _ => self.finish_cancel(index),
        }
    }

    fn finish_cancel(&mut self, index: usize) {
        if self.tasks.remove(index).batch {
            self.batch.done += 1;
            self.batch.cancelled += 1;
        }
    }
}

enum PluginActivation {
    Install(Vec<PluginVersionRef>),
    Rollback(PluginVersionRef),
}

enum PluginEvent {
    Progress(String, usize, usize),
    Staging(String),
    Staged(String, PluginResult<()>),
    Activated(
        Vec<PluginVersionRef>,
        PluginResult<PluginBatchInstallResult>,
    ),
    RolledBack(PluginVersionRef, PluginResult<LocalPlugins>),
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

const PREVIEW_VIEW_PLUGIN: &str = "quick-controls";
const PREVIEW_VIEW_ID: &str = "main";
const PREVIEW_TICK: Duration = Duration::from_millis(150);

#[derive(Default)]
struct PreviewPluginRelease {
    version: &'static str,
    summary: &'static str,
    changelog: &'static str,
    added_permissions: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewUpdatePhase {
    Downloading(u8),
    Staging,
    PendingActivation,
    Activating,
}

struct PreviewUpdateTask {
    phase: PreviewUpdatePhase,
    batch: bool,
}

struct PreviewPlugin {
    installed: InstalledPluginRow,
    release: Option<PreviewPluginRelease>,
    task: Option<PreviewUpdateTask>,
}

impl PreviewPlugin {
    fn new(
        id: &str,
        name: &str,
        version: &str,
        kind: &str,
        release: Option<PreviewPluginRelease>,
    ) -> Self {
        Self {
            installed: InstalledPluginRow {
                id: id.into(),
                name: name.into(),
                version: version.into(),
                kind: kind.into(),
                trust: trust_label("official").into(),
                permissions: format_permissions(&[]).into(),
                slot_hint: catalog_slot_hint(kind).into(),
                enabled: true,
                ..Default::default()
            },
            release,
            task: None,
        }
    }

    fn available(&self) -> Option<&PreviewPluginRelease> {
        self.release
            .as_ref()
            .filter(|release| self.installed.version != release.version)
    }

    fn start(&mut self, approve: bool, batch: bool) -> bool {
        if self.task.is_some()
            || !self
                .available()
                .is_some_and(|release| approve || release.added_permissions.is_empty())
        {
            return false;
        }
        self.task = Some(PreviewUpdateTask {
            phase: PreviewUpdatePhase::Downloading(0),
            batch,
        });
        true
    }

    fn activate(&mut self, batch: &mut PluginBatch) {
        if let (Some(task), Some(release)) = (self.task.take(), &self.release) {
            self.installed.version = release.version.into();
            self.installed.update_skipped = false;
            if !release.added_permissions.is_empty() {
                self.installed.permissions =
                    format_permissions(&["set_performance".into(), "set_conservation".into()])
                        .into();
                self.installed.enabled = true;
            }
            batch.done += i32::from(task.batch);
        }
    }

    fn advance(&mut self, viewing: bool, batch: &mut PluginBatch) {
        use PreviewUpdatePhase::*;

        let Some(task) = &mut self.task else { return };
        task.phase = match task.phase {
            Downloading(percent) if percent < 100 => Downloading(percent + 20),
            Downloading(_) => Staging,
            Staging | Activating if viewing => PendingActivation,
            PendingActivation if viewing => PendingActivation,
            Staging | PendingActivation => Activating,
            Activating => {
                self.activate(batch);
                return;
            }
        };
    }

    fn render(&self, detected: bool) -> InstalledPluginRow {
        use PreviewUpdatePhase::*;

        let mut row = self.installed.clone();
        if detected && let Some(release) = self.available() {
            row.update_version = release.version.into();
            row.update_summary = release.summary.into();
            row.update_changelog_url = release.changelog.into();
            row.update_requires_reapproval = !release.added_permissions.is_empty();
            row.update_added_permissions = release.added_permissions.into();
        }
        if let Some(task) = &self.task {
            let (state, progress, text) = match task.phase {
                Downloading(percent) => (
                    "downloading",
                    f32::from(percent) / 100.0,
                    format!("{percent}%"),
                ),
                Staging => ("staging", 1.0, "正在校验…".into()),
                PendingActivation => ("pending-activation", 1.0, String::new()),
                Activating => ("activating", 1.0, "正在应用…".into()),
            };
            row.update_state = state.into();
            row.update_progress = progress;
            row.update_progress_text = text.into();
            row.busy = task.phase != PendingActivation;
        }
        row
    }
}

struct PluginUpdatePreview {
    plugins: [PreviewPlugin; 4],
    detected: bool,
    batch: PluginBatch,
    timer: Timer,
}

impl PluginUpdatePreview {
    fn new() -> Self {
        let scanner = PreviewPlugin::new(
            "game-library-scanner",
            "游戏库扫描器",
            "1.9.0",
            "game_discovery",
            Some(PreviewPluginRelease {
                version: "2.0.0",
                summary: "优化大型游戏库的扫描速度和结果去重。",
                changelog: "https://github.com/wxz0/legion-rust-plugins/releases/tag/game-library-scanner-v2.0.0",
                ..Default::default()
            }),
        );
        let mut quick = PreviewPlugin::new(
            PREVIEW_VIEW_PLUGIN,
            "快捷控制",
            "1.0.0",
            "event",
            Some(PreviewPluginRelease {
                version: "1.2.0",
                summary: "改进快捷控制扩展页的状态展示。",
                ..Default::default()
            }),
        );
        quick.installed.slot_hint = "侧边栏独立页".into();
        let power = PreviewPlugin::new(
            "power-assistant",
            "电源助手",
            "1.0.0",
            "event",
            Some(PreviewPluginRelease {
                version: "2.0.0",
                summary: "加入性能模式与电池养护控制。",
                added_permissions: "新增权限：切换性能模式、切换电池养护",
                ..Default::default()
            }),
        );
        let mut broken = PreviewPlugin::new("broken-demo", "故障回退示例", "2.0.0", "event", None);
        broken.installed.enabled = false;
        broken.installed.error = "模拟插件加载失败，可回退到上一已验证版本".into();
        broken.installed.rollback_version = "1.9.0".into();
        Self {
            plugins: [scanner, quick, power, broken],
            detected: false,
            batch: PluginBatch::default(),
            timer: Timer::default(),
        }
    }

    fn batch_running(&self) -> bool {
        self.plugins
            .iter()
            .any(|plugin| plugin.task.as_ref().is_some_and(|task| task.batch))
    }

    fn select_view(&self, device: &Device, id: &str, view_id: &str) {
        let Some(plugin) = self.plugins.iter().find(|plugin| {
            plugin.installed.id == id && plugin.installed.enabled && id == PREVIEW_VIEW_PLUGIN
        }) else {
            return;
        };
        if view_id != PREVIEW_VIEW_ID {
            return;
        }
        if device.get_active_plugin_view().plugin_id != id {
            device.set_active_plugin_id(id.into());
            device.set_active_plugin_view_id(view_id.into());
            device.set_active_plugin_title(plugin.installed.name.clone());
            device.set_active_plugin_view(PluginSectionItem {
                plugin_id: id.into(),
                view_id: view_id.into(),
                title: plugin.installed.name.clone(),
                summary: "此扩展页显示当前生效的模拟插件版本。".into(),
                ..Default::default()
            });
        }
        device.set_page(Page::PluginView);
        self.render(device);
    }

    fn advance(&mut self, device: &Device) {
        let active = device.get_active_plugin_id();
        for plugin in &mut self.plugins {
            let viewing = device.get_page() == Page::PluginView && active == plugin.installed.id;
            plugin.advance(viewing, &mut self.batch);
        }
        self.render(device);
        if self.plugins.iter().all(|plugin| plugin.task.is_none()) {
            self.timer.stop();
        }
    }

    fn render(&self, device: &Device) {
        let nav: Vec<_> = self
            .plugins
            .iter()
            .filter(|plugin| plugin.installed.id == PREVIEW_VIEW_PLUGIN && plugin.installed.enabled)
            .map(|plugin| PluginNavItem {
                plugin_id: plugin.installed.id.clone(),
                view_id: PREVIEW_VIEW_ID.into(),
                title: plugin.installed.name.clone(),
                symbol: "\u{E713}".into(),
            })
            .collect();
        let rows: Vec<_> = self
            .plugins
            .iter()
            .map(|plugin| {
                let mut row = plugin.render(self.detected);
                let (link, label, view) =
                    resolve_plugin_action(&row.id, &row.kind, &row.slot_hint, &nav);
                row.has_action = link;
                row.action_label = label.into();
                row.sidebar_view_id = view.into();
                row
            })
            .collect();
        sync_model(&device.get_plugin_nav_items(), nav, |next| {
            device.set_plugin_nav_items(next)
        });
        sync_registry_rows(
            device,
            rows.iter()
                .map(|row| RegistryRow {
                    id: row.id.clone(),
                    name: row.name.clone(),
                    version: if row.update_version.is_empty() {
                        row.version.clone()
                    } else {
                        row.update_version.clone()
                    },
                    summary: row.update_summary.clone(),
                    trust: row.trust.clone(),
                    kind: row.kind.clone(),
                    slot_hint: row.slot_hint.clone(),
                    installed_version: row.version.clone(),
                    installed_enabled: row.enabled,
                    busy: row.busy,
                })
                .collect(),
        );
        self.render_view(device, &rows);
        sync_model(&device.get_installed_plugins(), rows, |next| {
            device.set_installed_plugins(next)
        });
        render_plugin_counts(device);
        self.batch.render(device, self.batch_running(), false);
    }

    fn render_view(&self, device: &Device, rows: &[InstalledPluginRow]) {
        let section = device.get_active_plugin_view();
        let active = rows
            .iter()
            .find(|row| row.id == section.plugin_id && row.enabled);
        let pending = active.filter(|row| {
            device.get_page() == Page::PluginView && row.update_state == "pending-activation"
        });
        device.set_plugin_view_pending_version(
            pending
                .map(|row| row.update_version.clone())
                .unwrap_or_default(),
        );
        if let Some(row) = active {
            sync_model(
                &section.controls,
                vec![PluginControlItem {
                    id: "active-version".into(),
                    kind: "text".into(),
                    label: "当前生效版本".into(),
                    text_value: format!("v{}", row.version).into(),
                    ..Default::default()
                }],
                |controls| {
                    device.set_active_plugin_view(PluginSectionItem {
                        controls,
                        ..section.clone()
                    })
                },
            );
        } else if !section.plugin_id.is_empty() {
            device.set_active_plugin_id("".into());
            device.set_active_plugin_view_id("".into());
            device.set_active_plugin_title("".into());
            device.set_active_plugin_view(PluginSectionItem::default());
            if device.get_page() == Page::PluginView {
                device.set_page(Page::Plugins);
            }
        }
    }

    fn action(&mut self, device: &Device, action: PluginAction) {
        match action {
            PluginAction::Check => {
                self.detected = true;
                if !self.batch_running() {
                    self.batch.summary_cleared = true;
                }
                device.set_plugin_update_banner_dismissed(false);
            }
            PluginAction::Batch { retry: false } if self.detected && !self.batch_running() => {
                let mut total = 0;
                for plugin in &mut self.plugins {
                    if !plugin.installed.update_skipped && plugin.start(false, true) {
                        total += 1;
                    }
                }
                if total > 0 {
                    self.batch = PluginBatch {
                        total,
                        ..Default::default()
                    };
                }
            }
            PluginAction::Update(id, approve) if self.detected => {
                if let Some(plugin) = self
                    .plugins
                    .iter_mut()
                    .find(|plugin| plugin.installed.id == id)
                {
                    plugin.start(approve, false);
                }
            }
            PluginAction::Cancel(id) => {
                for plugin in &mut self.plugins {
                    if id.as_deref().is_none_or(|id| plugin.installed.id == id)
                        && plugin
                            .task
                            .as_ref()
                            .is_some_and(|task| task.phase != PreviewUpdatePhase::Activating)
                    {
                        let batch = plugin.task.take().is_some_and(|task| task.batch);
                        self.batch.done += i32::from(batch);
                        self.batch.cancelled += i32::from(batch);
                    }
                }
            }
            PluginAction::Dismiss => device.set_plugin_update_banner_dismissed(true),
            PluginAction::ClearSummary => self.batch.summary_cleared = true,
            PluginAction::Skip(id, version) if self.detected => {
                if let Some(plugin) = self
                    .plugins
                    .iter_mut()
                    .find(|plugin| plugin.installed.id == id)
                    && plugin.task.is_none()
                    && plugin
                        .available()
                        .is_some_and(|release| release.version == version)
                {
                    plugin.installed.update_skipped = true;
                }
            }
            PluginAction::Changelog(url) if legion_update::valid_plugin_changelog_url(&url) => {
                device.set_notice("离线插件更新演示 · 发行说明链接仅供预览".into());
            }
            PluginAction::ApplyNow(id) => {
                if let Some(plugin) = self
                    .plugins
                    .iter_mut()
                    .find(|plugin| plugin.installed.id == id)
                    && plugin
                        .task
                        .as_ref()
                        .is_some_and(|task| task.phase == PreviewUpdatePhase::PendingActivation)
                {
                    plugin.activate(&mut self.batch);
                }
            }
            PluginAction::Rollback(id, version) => {
                if let Some(plugin) = self
                    .plugins
                    .iter_mut()
                    .find(|plugin| plugin.installed.id == id)
                    && !plugin.installed.error.is_empty()
                    && plugin.installed.rollback_version == version
                {
                    plugin.installed.version = version.into();
                    plugin.installed.error = "".into();
                    plugin.installed.rollback_version = "".into();
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn bind_plugin_update_preview(
    window: &AppWindow,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let device = window.global::<Device>();
    device.set_connected(true);
    device.set_mock(true);
    device.set_notice("离线插件更新演示".into());
    device.set_auto_check_update(true);
    device.set_auto_check_plugin_update(true);
    device.on_plugin_matches(|query, text| plugin_matches(&query, &text));

    let preview = Rc::new(RefCell::new(PluginUpdatePreview::new()));
    preview.borrow().render(&device);

    let handle = window.as_weak();
    let state = Rc::downgrade(&preview);
    Timer::single_shot(Duration::from_millis(1500), move || {
        if let (Some(window), Some(state)) = (handle.upgrade(), state.upgrade()) {
            let device = window.global::<Device>();
            let mut preview = state.borrow_mut();
            if device.get_auto_check_plugin_update() && !preview.detected {
                preview.detected = true;
                preview.render(&device);
            }
        }
    });

    let handle = window.as_weak();
    let state = Rc::downgrade(&preview);
    let tick = move || {
        if let (Some(window), Some(state)) = (handle.upgrade(), state.upgrade()) {
            state.borrow_mut().advance(&window.global::<Device>());
        }
    };
    let handle = window.as_weak();
    let state = preview.clone();
    let dispatch = move |action| {
        if let Some(window) = handle.upgrade() {
            let device = window.global::<Device>();
            let mut preview = state.borrow_mut();
            preview.action(&device, action);
            preview.render(&device);
            if !preview.timer.running()
                && preview.plugins.iter().any(|plugin| plugin.task.is_some())
            {
                preview
                    .timer
                    .start(TimerMode::Repeated, PREVIEW_TICK, tick.clone());
            }
        }
    };
    bind_plugin_update_actions(&device, dispatch.clone());
    device.on_registry_download(move |id| dispatch(PluginAction::Update(id.to_string(), false)));

    let handle = window.as_weak();
    let state = preview.clone();
    device.on_installed_plugin_toggle(move |id, enabled| {
        if let Some(window) = handle.upgrade() {
            let mut preview = state.borrow_mut();
            if let Some(plugin) = preview
                .plugins
                .iter_mut()
                .find(|plugin| plugin.installed.id == id)
                && plugin
                    .task
                    .as_ref()
                    .is_none_or(|task| task.phase == PreviewUpdatePhase::PendingActivation)
                && (!enabled || plugin.installed.error.is_empty())
            {
                plugin.installed.enabled = enabled;
                preview.render(&window.global::<Device>());
            }
        }
    });
    let handle = window.as_weak();
    device.on_select_plugin_view(move |id, view_id| {
        if let Some(window) = handle.upgrade() {
            preview
                .borrow()
                .select_view(&window.global::<Device>(), &id, &view_id);
        }
    });
    let handle = window.as_weak();
    device.on_open_plugin_slot(move |id| {
        if id == "game-library-scanner"
            && let Some(window) = handle.upgrade()
        {
            let device = window.global::<Device>();
            device.set_overlay_detail(false);
            device.set_game_tab(true);
            device.set_page(Page::Automation);
        }
    });
    let handle = window.as_weak();
    device.on_set_auto_check_update(move |enabled| {
        if let Some(window) = handle.upgrade() {
            window.global::<Device>().set_auto_check_update(enabled);
        }
    });
    let handle = window.as_weak();
    device.on_set_auto_check_plugin_update(move |enabled| {
        if let Some(window) = handle.upgrade() {
            window
                .global::<Device>()
                .set_auto_check_plugin_update(enabled);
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

fn spawn_plugin_worker<T: Send + 'static>(
    output: &mpsc::Sender<WorkerEvent>,
    run: impl AsyncFnOnce(mpsc::Sender<WorkerEvent>) -> PluginResult<T> + Send + 'static,
    finish: impl FnOnce(PluginResult<T>) -> WorkerEvent + Clone + Send + 'static,
) {
    let worker_output = output.clone();
    let worker_finish = finish.clone();
    let worker = thread::Builder::new()
        .name("legion-ui-plugin".into())
        .spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())
                .and_then(|runtime| runtime.block_on(run(worker_output.clone())));
            notify_worker_event(&worker_output, worker_finish(result));
        });
    if let Err(error) = worker {
        notify_worker_event(output, finish(Err(error.to_string())));
    }
}

fn stage_plugin(
    output: &mpsc::Sender<WorkerEvent>,
    catalog: Arc<Catalog>,
    id: String,
    mut cancelled: oneshot::Receiver<()>,
    permit: OwnedSemaphorePermit,
) {
    let worker_id = id.clone();
    spawn_plugin_worker(
        output,
        async move |output| {
            let _permit = permit;
            let downloads = Downloads::new().map_err(|error| error.to_string())?;
            let mut last_progress = Instant::now().checked_sub(Duration::from_millis(80));
            let download = downloads.download_plugin_with_progress(
                &catalog,
                &worker_id,
                HOST_VERSION,
                APP_VERSION,
                |received, total| {
                    let now = Instant::now();
                    if last_progress
                        .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(80))
                    {
                        last_progress = Some(now);
                        notify_worker_event(
                            &output,
                            WorkerEvent::Plugin(PluginEvent::Progress(
                                worker_id.clone(),
                                received,
                                total,
                            )),
                        );
                    }
                },
            );
            let package = tokio::select! {
                biased;
                _ = &mut cancelled => return Err("已取消。".into()),
                package = download => package.map_err(|error| error.to_string())?,
            };
            if cancelled.try_recv().is_ok() {
                return Err("已取消。".into());
            }
            notify_worker_event(
                &output,
                WorkerEvent::Plugin(PluginEvent::Staging(worker_id)),
            );
            let root = app_data::product_data().map_err(|error| error.to_string())?;
            legion_update::install_plugin(&root, &package).map_err(|error| error.to_string())
        },
        move |result| WorkerEvent::Plugin(PluginEvent::Staged(id, result)),
    );
}

fn activate_plugins(output: &mpsc::Sender<WorkerEvent>, request: PluginActivation) {
    match request {
        PluginActivation::Install(items) => {
            let targets = items.clone();
            spawn_plugin_worker(
                output,
                async move |_| {
                    let client = Client::for_desktop(false).map_err(|error| error.to_string())?;
                    client
                        .plugin_install_batch(items)
                        .await
                        .map_err(|error| error.to_string())
                },
                move |result| WorkerEvent::Plugin(PluginEvent::Activated(targets, result)),
            );
        }
        PluginActivation::Rollback(item) => {
            let target = item.clone();
            spawn_plugin_worker(
                output,
                async move |_| {
                    let client = Client::for_desktop(false).map_err(|error| error.to_string())?;
                    client
                        .plugin_rollback(item.id, item.version)
                        .await
                        .map_err(|error| error.to_string())
                },
                move |result| WorkerEvent::Plugin(PluginEvent::RolledBack(target, result)),
            );
        }
    }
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
        let plugin_ids = match &job {
            Job::SetInstalledEnabled(id, _) | Job::Uninstall(id) => vec![id.clone()],
            Job::Grant(grants) => grants.iter().map(|grant| grant.id.clone()).collect(),
            _ => Vec::new(),
        };
        let queue = self.plugin_update_queue.borrow();
        if plugin_ids.iter().any(|id| queue.has_active(id)) {
            return false;
        }
        let installed_revision = queue.installed_revision;
        drop(queue);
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
            plugin_ids,
            installed_revision,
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
        let plugin_interval = config::jittered_plugin_update_interval(random_seed());
        let check = |force: bool| {
            let handle = window.as_weak();
            let control = Rc::downgrade(self);
            move || {
                if let (Some(window), Some(control)) = (handle.upgrade(), control.upgrade()) {
                    let device = window.global::<Device>();
                    control.auto_check(&device, force, interval);
                    if !force {
                        control.request_plugin_check(&device, Some(plugin_interval));
                    }
                }
            }
        };
        // Every launch checks once (still honouring the user's auto-check switch).
        slint::Timer::single_shot(Duration::from_secs(2), check(true));
        let handle = window.as_weak();
        let control = Rc::downgrade(self);
        slint::Timer::single_shot(Duration::from_secs(6), move || {
            if let (Some(window), Some(control)) = (handle.upgrade(), control.upgrade()) {
                control.request_plugin_check(&window.global::<Device>(), None);
            }
        });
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

    fn request_plugin_check(&self, device: &Device, interval: Option<u64>) {
        let mut check = self.plugin_check.borrow_mut();
        if interval.is_none_or(|interval| {
            let last = check
                .last_success
                .unwrap_or_else(config::last_plugin_update_check_at);
            unix_secs().saturating_sub(last) >= interval
        }) {
            check.due = true;
        }
        drop(check);
        self.poll_plugin_check(device);
    }

    fn poll_plugin_check(&self, device: &Device) {
        let mut check = self.plugin_check.borrow_mut();
        if self.mock
            || !check.due
            || check.running
            || check.retry_at.is_some_and(|at| Instant::now() < at)
        {
            return;
        }
        let installed = (self.loaded_local.get() && device.get_connected())
            .then(|| !self.plugin_update_queue.borrow().installed.is_empty());
        match plugin_check_readiness(
            config::auto_check_plugin_update(),
            installed,
            !plugin_game_active(device),
        ) {
            CheckReadiness::Skip => check.due = false,
            CheckReadiness::Wait => {}
            CheckReadiness::Start => {
                drop(check);
                self.start_catalog(device, false);
            }
        }
    }

    fn start_catalog(&self, device: &Device, manual: bool) {
        let mut check = self.plugin_check.borrow_mut();
        if manual {
            device.set_plugin_update_banner_dismissed(false);
            render_plugin_counts(device);
            check.manual = true;
            device.set_registry_busy(true);
            device.set_registry_catalog_error("".into());
            device.set_registry_catalog_error_detail("".into());
        }
        if check.running {
            return;
        }
        check.running = true;
        let load_cache = self.catalog.borrow().is_none();
        spawn_plugin_worker(
            &self.output,
            async move |output| {
                let root = app_data::product_data().map_err(|error| error.to_string())?;
                if load_cache
                    && let Ok(Some(catalog)) = legion_update::load_cached_plugin_catalog(&root)
                {
                    notify_worker_event(&output, WorkerEvent::CachedCatalog(catalog));
                }
                Downloads::new()
                    .map_err(|error| error.to_string())?
                    .plugin_catalog_cached(&root)
                    .await
                    .map_err(|error| error.to_string())
            },
            WorkerEvent::CatalogFinished,
        );
    }

    fn finish_catalog(&self, device: &Device, result: PluginResult<Catalog>) {
        let mut check = self.plugin_check.borrow_mut();
        let manual = std::mem::take(&mut check.manual);
        check.running = false;
        if manual {
            device.set_registry_busy(false);
        }
        match result {
            Ok(catalog) => {
                let now = unix_secs();
                check.due = false;
                check.failures = 0;
                check.retry_at = None;
                check.last_success = Some(now);
                if !self.mock {
                    let _ = config::set_last_plugin_update_check_at(now);
                }
                drop(check);
                self.apply_catalog(device, catalog);
                if manual {
                    self.message(
                        device,
                        REGISTRY,
                        if device.get_registry_items().row_count() == 0 {
                            "暂无兼容插件。"
                        } else {
                            ""
                        },
                    );
                }
            }
            Err(error) => {
                check.back_off(Instant::now());
                if manual {
                    device.set_registry_catalog_error(catalog_error_reason(&error).into());
                    device.set_registry_catalog_error_detail(error.into());
                }
            }
        }
    }

    fn apply_catalog(&self, device: &Device, catalog: Catalog) {
        let mut queue = self.plugin_update_queue.borrow_mut();
        queue.skipped.retain(|id, skipped| {
            let superseded = catalog
                .compatible(id, HOST_VERSION, APP_VERSION)
                .is_some_and(|(_, release)| newer_plugin_version(&release.version, skipped));
            if superseded && !self.mock {
                let _ = config::clear_skipped_plugin_version(id);
            }
            !superseded
        });
        let rows = catalog
            .plugins()
            .iter()
            .filter_map(|plugin| {
                let (_, release) = catalog.compatible(&plugin.id, HOST_VERSION, APP_VERSION)?;
                let installed = queue.installed.get(&plugin.id);
                Some(RegistryRow {
                    id: plugin.id.as_str().into(),
                    name: plugin.name.as_str().into(),
                    version: release.version.as_str().into(),
                    summary: plugin.summary.as_str().into(),
                    trust: trust_label(&plugin.trust_tier).into(),
                    kind: plugin.kind.as_str().into(),
                    slot_hint: catalog_slot_hint(&plugin.kind).into(),
                    installed_version: installed
                        .map(|row| row.version.as_str())
                        .unwrap_or_default()
                        .into(),
                    installed_enabled: installed.is_some_and(|row| row.enabled),
                    busy: queue
                        .task_index(&plugin.id)
                        .is_some_and(|index| queue.tasks[index].busy()),
                })
            })
            .collect();
        drop(queue);
        sync_registry_rows(device, rows);
        self.catalog.replace(Some(Arc::new(catalog)));
        self.render_installed(device);
    }

    fn render_installed(&self, device: &Device) {
        let queue = self.plugin_update_queue.borrow();
        let catalog = self.catalog.borrow();
        apply_installed_plugins(device, queue.installed.values(), |item, row| {
            if let Some(candidate) = catalog
                .as_deref()
                .and_then(|catalog| queue.candidate(catalog, &item.id))
            {
                row.update_version = candidate.release.version.as_str().into();
                row.update_summary = candidate.release.summary.as_str().into();
                row.update_changelog_url = candidate.release.changelog_url().into();
                row.update_skipped = candidate.skipped;
                row.update_requires_reapproval = !candidate.scope_changes.is_empty();
                row.update_added_permissions = candidate.scope_changes.into();
            }
            render_plugin_row(row, &queue, &item.id);
        });
        render_plugin_counts(device);
    }

    fn apply_installed_result(&self, device: &Device, local: LocalPlugins, ids: &[String]) {
        let mut queue = self.plugin_update_queue.borrow_mut();
        // Each mutation owns its target IDs. A concurrent mutation of another plugin may
        // have finished after this worker took its LocalPlugins snapshot.
        for id in ids {
            queue.installed.remove(id);
            queue.notices.remove(id);
        }
        queue.installed.extend(
            local
                .installed
                .into_iter()
                .filter(|item| ids.contains(&item.id))
                .map(|item| (item.id.clone(), item)),
        );
        queue.installed_revision += 1;
        drop(queue);
        self.render_installed(device);
    }

    fn apply_local_result(&self, device: &Device, local: LocalPlugins, installed_revision: u64) {
        let mut queue = self.plugin_update_queue.borrow_mut();
        let LocalPlugins {
            allowed,
            items,
            installed,
        } = local;
        if queue.installed_revision == installed_revision {
            queue.installed = installed
                .into_iter()
                .map(|item| (item.id.clone(), item))
                .collect();
        }
        drop(queue);
        apply_local_items(device, allowed, items);
        self.render_installed(device);
    }

    fn locked_plugin_ids(&self) -> Vec<String> {
        self.working.borrow()[REGISTRY]
            .as_ref()
            .map(|work| work.plugin_ids.clone())
            .unwrap_or_default()
    }

    fn may_enqueue_plugin(&self, device: &Device) -> bool {
        !self.mock && device.get_connected() && self.loaded_local.get()
    }

    fn queue_plugin(&self, device: &Device, id: &str, approve_scope: bool, market: bool) {
        if self.mock && market {
            self.message(device, REGISTRY, "模拟模式下不能安装线上插件。");
        }
        if !self.may_enqueue_plugin(device)
            || self.locked_plugin_ids().iter().any(|locked| locked == id)
        {
            return;
        }
        let Some(catalog) = self.catalog.borrow().clone() else {
            return;
        };
        let mut queue = self.plugin_update_queue.borrow_mut();
        let (version, needs_approval) = if queue.installed.contains_key(id) {
            let Some(candidate) = queue.candidate(&catalog, id) else {
                return;
            };
            let needs_approval = !candidate.scope_changes.is_empty();
            if needs_approval && !approve_scope {
                if market {
                    self.message(device, REGISTRY, &format!("更新 {id} 前需要确认权限变更。"));
                }
                return;
            }
            (candidate.release.version.clone(), needs_approval)
        } else if market {
            let Some((_, release)) = catalog.compatible(id, HOST_VERSION, APP_VERSION) else {
                return;
            };
            (release.version.clone(), false)
        } else {
            return;
        };
        let target = PluginVersionRef {
            id: id.into(),
            version,
            approve_scope: needs_approval && approve_scope,
        };
        let enqueued = queue.enqueue(PluginTask::new(target, Some(catalog), false));
        drop(queue);
        self.drive_plugin_queue(device, enqueued);
    }

    fn queue_rollback(&self, device: &Device, id: &str, version: &str) {
        if !self.may_enqueue_plugin(device)
            || self.locked_plugin_ids().iter().any(|locked| locked == id)
        {
            return;
        }
        let mut queue = self.plugin_update_queue.borrow_mut();
        if queue
            .installed
            .get(id)
            .and_then(|item| item.previous_version.as_deref())
            != Some(version)
        {
            return;
        }
        let target = PluginVersionRef {
            id: id.into(),
            version: version.into(),
            approve_scope: false,
        };
        let enqueued = queue.enqueue(PluginTask::new(target, None, false));
        drop(queue);
        self.drive_plugin_queue(device, enqueued);
    }

    fn queue_batch(&self, device: &Device, retry: bool) {
        if !self.may_enqueue_plugin(device) {
            return;
        }
        let Some(catalog) = self.catalog.borrow().clone() else {
            return;
        };
        let locked = self.locked_plugin_ids();
        let enqueued = self
            .plugin_update_queue
            .borrow_mut()
            .enqueue_batch(&catalog, &locked, retry);
        self.drive_plugin_queue(device, enqueued);
    }

    fn skip_plugin_version(&self, device: &Device, id: &str, version: &str) {
        let mut queue = self.plugin_update_queue.borrow_mut();
        if !self
            .catalog
            .borrow()
            .as_deref()
            .and_then(|catalog| queue.candidate(catalog, id))
            .is_some_and(|candidate| candidate.release.version == version)
        {
            return;
        }
        if !self.mock
            && let Err(error) = config::set_skipped_plugin_version(id, Some(version))
        {
            self.message(
                device,
                REGISTRY,
                &format!("无法保存跳过的版本（{error}）。"),
            );
            return;
        }
        queue.skipped.insert(id.into(), version.into());
        drop(queue);
        self.render_installed(device);
    }

    fn drive_plugin_queue(&self, device: &Device, mut changed: bool) {
        let mut guards = PluginGuards::from_device(device);
        guards.connected &= self.may_enqueue_plugin(device);
        let mut queue = self.plugin_update_queue.borrow_mut();
        changed |= !queue.tasks.is_empty() && guards != queue.guards;
        queue.guards = guards;
        if let Some(request) = queue.next_activation() {
            activate_plugins(&self.output, request);
            changed = true;
        }
        while let Some((catalog, id, cancelled, permit)) = queue.next_download() {
            stage_plugin(&self.output, catalog, id, cancelled, permit);
            changed = true;
        }
        drop(queue);
        if changed {
            self.render_queue(device);
        }
    }

    fn render_queue(&self, device: &Device) {
        let queue = self.plugin_update_queue.borrow();
        let rows = device.get_installed_plugins();
        for (index, row) in rows.iter().enumerate() {
            let mut updated = row.clone();
            render_plugin_row(&mut updated, &queue, row.id.as_str());
            if updated != row {
                rows.set_row_data(index, updated);
            }
        }
        let rows = device.get_registry_items();
        for (index, mut row) in rows.iter().enumerate() {
            let busy = queue
                .task_index(row.id.as_str())
                .is_some_and(|i| queue.tasks[i].busy());
            if row.busy != busy {
                row.busy = busy;
                rows.set_row_data(index, row);
            }
        }
        let pending = queue
            .guards
            .view
            .as_deref()
            .and_then(|id| queue.task_index(id))
            .map(|index| &queue.tasks[index])
            .filter(|task| task.label(&queue.guards) == "pending-activation");
        device.set_plugin_view_pending_version(
            pending
                .map(|task| task.target.version.as_str())
                .unwrap_or_default()
                .into(),
        );
        queue.batch.render(
            device,
            queue.batch_running(),
            queue.guards.game && queue.tasks.iter().any(PluginTask::waiting_for_game),
        );
    }

    fn handle_plugin_event(&self, device: &Device, event: PluginEvent) -> bool {
        match event {
            PluginEvent::Progress(id, received, total) => {
                let mut queue = self.plugin_update_queue.borrow_mut();
                if let Some(index) = queue.task_index(&id)
                    && matches!(queue.tasks[index].state, PluginTaskState::Downloading(_))
                {
                    queue.tasks[index].progress = (received, total);
                    let rows = device.get_installed_plugins();
                    if let Some((index, mut row)) = rows
                        .iter()
                        .enumerate()
                        .find(|(_, row)| row.id == id.as_str())
                    {
                        render_plugin_row(&mut row, &queue, &id);
                        rows.set_row_data(index, row);
                    }
                }
                false
            }
            PluginEvent::Staging(id) => {
                let mut queue = self.plugin_update_queue.borrow_mut();
                if let Some(index) = queue.task_index(&id)
                    && matches!(queue.tasks[index].state, PluginTaskState::Downloading(_))
                {
                    queue.tasks[index].state = PluginTaskState::Staging;
                    queue.tasks[index].progress = (1, 1);
                }
                true
            }
            PluginEvent::Staged(id, result) => {
                let mut queue = self.plugin_update_queue.borrow_mut();
                if let Some(index) = queue.task_index(&id) {
                    if matches!(queue.tasks[index].state, PluginTaskState::Cancelling) {
                        queue.finish_cancel(index);
                    } else if let Err(error) = result {
                        if !queue.installed.contains_key(&id) {
                            self.message(device, REGISTRY, &format!("无法安装 {id}：{error}"));
                        }
                        queue.finish(index, Err(error));
                    } else {
                        queue.tasks[index].state = PluginTaskState::Staged;
                    }
                }
                true
            }
            PluginEvent::Activated(targets, result) => {
                self.finish_plugin_activation(device, targets, result);
                true
            }
            PluginEvent::RolledBack(target, result) => {
                let result = result.map(|local| {
                    self.apply_installed_result(device, local, std::slice::from_ref(&target.id))
                });
                let mut queue = self.plugin_update_queue.borrow_mut();
                if let Some(index) = queue.task_index(&target.id) {
                    queue.finish(index, result);
                }
                true
            }
        }
    }

    fn finish_plugin_activation(
        &self,
        device: &Device,
        targets: Vec<PluginVersionRef>,
        result: PluginResult<PluginBatchInstallResult>,
    ) {
        let new_installs = {
            let queue = self.plugin_update_queue.borrow();
            targets
                .iter()
                .filter(|target| !queue.installed.contains_key(&target.id))
                .map(|target| target.id.clone())
                .collect::<Vec<_>>()
        };
        let result = result.map(|result| {
            let ids = targets
                .iter()
                .map(|target| target.id.clone())
                .collect::<Vec<_>>();
            self.apply_installed_result(device, result.local, &ids);
            result.items
        });
        let mut queue = self.plugin_update_queue.borrow_mut();
        for target in targets {
            let Some(index) = queue.task_index(&target.id) else {
                continue;
            };
            let outcome = result.as_ref().map_err(Clone::clone).and_then(|items| {
                items
                    .iter()
                    .find(|item| item.id == target.id && item.version == target.version)
                    .ok_or_else(|| "后台未返回该插件的更新结果。".to_string())
            });
            let outcome = outcome.and_then(|item| {
                if !item.ok {
                    return Err(item
                        .error
                        .clone()
                        .unwrap_or_else(|| "后台未能激活插件。".into()));
                }
                if item.requires_reapproval {
                    queue
                        .notices
                        .insert(target.id.clone(), "请核对插件权限并重新启用。".into());
                }
                Ok(())
            });
            if new_installs.contains(&target.id) {
                let message = match &outcome {
                    Ok(()) => format!("已安装 {}，可在「已安装」中启用。", target.id),
                    Err(error) => format!("无法安装 {}：{error}", target.id),
                };
                self.message(device, REGISTRY, &message);
            }
            queue.finish(index, outcome);
        }
    }

    pub(crate) fn poll(&self, window: &AppWindow) {
        let device = window.global::<Device>();
        let connected = device.get_connected();
        let page = device.get_page();
        let left_plugins_page =
            self.was_on_plugins_page.replace(page == Page::Plugins) && page != Page::Plugins;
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
        if left_plugins_page {
            let mut queue = self.plugin_update_queue.borrow_mut();
            if !queue.batch_running() && queue.batch.failed == 0 && !queue.batch.summary_cleared {
                queue.batch.summary_cleared = true;
                device.set_plugin_batch_summary("".into());
            }
        }
        self.poll_plugin_check(&device);
    }

    fn drain(&self, window: &AppWindow) {
        let device = window.global::<Device>();
        let mut queue_changed = false;
        for event in self.incoming.try_iter() {
            let (slot, result) = match event {
                WorkerEvent::Progress(received, total) => {
                    render_download_progress(&device, received, total);
                    continue;
                }
                WorkerEvent::Finished(slot, result) => (slot, *result),
                WorkerEvent::CachedCatalog(catalog) => {
                    if self.catalog.borrow().is_none() {
                        self.apply_catalog(&device, catalog);
                    }
                    continue;
                }
                WorkerEvent::CatalogFinished(result) => {
                    self.finish_catalog(&device, result);
                    continue;
                }
                WorkerEvent::Plugin(event) => {
                    queue_changed |= self.handle_plugin_event(&device, event);
                    continue;
                }
            };
            let work = self.working.borrow_mut()[slot].take();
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
                Ok(Output::Granted(outcomes)) => self.finish_grants(&device, outcomes),
                Ok(Output::Uninstalled(id)) => {
                    let mut queue = self.plugin_update_queue.borrow_mut();
                    queue.skipped.remove(&id);
                    if let Some(index) = queue.task_index(&id) {
                        queue.tasks.remove(index);
                    }
                    drop(queue);
                    self.apply_installed_result(
                        &device,
                        LocalPlugins::default(),
                        std::slice::from_ref(&id),
                    );
                    clear_scan_feedback(&device, &id);
                    let message = if !self.mock
                        && let Err(error) = config::clear_skipped_plugin_version(&id)
                    {
                        format!("已卸载 {id}，无法清除跳过的版本（{error}）。")
                    } else {
                        format!("已卸载 {id}。")
                    };
                    self.message(&device, REGISTRY, &message);
                }
                Ok(Output::Local(status)) => {
                    if slot == LOCAL {
                        self.loaded_local.set(true);
                        self.local_allow_rollback.set(None);
                        let revision = work.as_ref().map_or_else(
                            || self.plugin_update_queue.borrow().installed_revision,
                            |work| work.installed_revision,
                        );
                        self.apply_local_result(&device, status, revision);
                        if !device.get_local_status().is_empty() {
                            self.message(&device, LOCAL, "");
                        }
                    } else if let Some(work) = work {
                        self.apply_installed_result(&device, status, &work.plugin_ids);
                        if !device.get_registry_status().is_empty() {
                            self.message(&device, REGISTRY, "");
                        }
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
        self.drive_plugin_queue(&device, queue_changed);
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
        plugin_update_queue: RefCell::new(PluginUpdateQueue {
            skipped: if mock {
                BTreeMap::new()
            } else {
                config::skipped_plugin_versions()
            },
            ..Default::default()
        }),
        plugin_check: Default::default(),
        working: Default::default(),
        entered_library: Default::default(),
        was_on_plugins_page: Default::default(),
        was_connected: Default::default(),
        loaded_local: Default::default(),
        local_allow_rollback: Default::default(),
        granting: Default::default(),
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
                control.start_catalog(&device, true);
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
        if control.plugin_update_queue.borrow().has_active(&id) {
            return;
        }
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
        if let Some(window) = handle.upgrade() {
            control.queue_plugin(&window.global::<Device>(), &id, false, true);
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
    bind_plugin_updates(window, &controls);
    bind_library_grant(window, &controls);
    controls
}

enum PluginAction {
    Check,
    Update(String, bool),
    Batch { retry: bool },
    Cancel(Option<String>),
    Dismiss,
    ClearSummary,
    Skip(String, String),
    Changelog(String),
    ApplyNow(String),
    Rollback(String, String),
}

fn bind_plugin_updates(window: &AppWindow, controls: &Rc<Controls>) {
    let device = window.global::<Device>();
    let handle = window.as_weak();
    let controls = controls.clone();
    let dispatch = move |action| {
        let Some(window) = handle.upgrade() else {
            return;
        };
        let device = window.global::<Device>();
        match action {
            PluginAction::Check => controls.start_catalog(&device, true),
            PluginAction::Update(id, approve) => {
                controls.queue_plugin(&device, &id, approve, false)
            }
            PluginAction::Batch { retry } => controls.queue_batch(&device, retry),
            PluginAction::Cancel(id) => {
                let mut queue = controls.plugin_update_queue.borrow_mut();
                if let Some(id) = id {
                    if let Some(index) = queue.task_index(&id) {
                        queue.cancel(index);
                    }
                } else {
                    for index in (0..queue.tasks.len()).rev() {
                        queue.cancel(index);
                    }
                }
                drop(queue);
                controls.drive_plugin_queue(&device, true);
            }
            PluginAction::Dismiss => {
                device.set_plugin_update_banner_dismissed(true);
                render_plugin_counts(&device);
            }
            PluginAction::ClearSummary => {
                controls
                    .plugin_update_queue
                    .borrow_mut()
                    .batch
                    .summary_cleared = true;
                controls.render_queue(&device);
            }
            PluginAction::Skip(id, version) => controls.skip_plugin_version(&device, &id, &version),
            PluginAction::Changelog(url) => {
                if legion_update::valid_plugin_changelog_url(&url)
                    && let Err(error) = open_notes_url(&window, &url)
                {
                    controls.message(&device, REGISTRY, &error.to_string());
                }
            }
            PluginAction::ApplyNow(id) => {
                let mut queue = controls.plugin_update_queue.borrow_mut();
                if let Some(index) = queue.task_index(&id)
                    && matches!(queue.tasks[index].state, PluginTaskState::Staged)
                {
                    queue.tasks[index].apply_now = true;
                }
                drop(queue);
                controls.drive_plugin_queue(&device, true);
            }
            PluginAction::Rollback(id, version) => controls.queue_rollback(&device, &id, &version),
        }
    };
    bind_plugin_update_actions(&device, dispatch);
}

fn bind_plugin_update_actions(device: &Device, dispatch: impl Fn(PluginAction) + Clone + 'static) {
    let invoke = dispatch.clone();
    device.on_plugin_check_updates(move || invoke(PluginAction::Check));
    let invoke = dispatch.clone();
    device.on_plugin_update_one(move |id, approve| {
        invoke(PluginAction::Update(id.to_string(), approve))
    });
    let invoke = dispatch.clone();
    device.on_plugin_update_all(move || invoke(PluginAction::Batch { retry: false }));
    let invoke = dispatch.clone();
    device.on_plugin_update_retry_failed(move || invoke(PluginAction::Batch { retry: true }));
    let invoke = dispatch.clone();
    device.on_plugin_update_cancel(move |id| invoke(PluginAction::Cancel(Some(id.to_string()))));
    let invoke = dispatch.clone();
    device.on_plugin_update_cancel_all(move || invoke(PluginAction::Cancel(None)));
    let invoke = dispatch.clone();
    device.on_plugin_update_dismiss_banner(move || invoke(PluginAction::Dismiss));
    let invoke = dispatch.clone();
    device.on_plugin_update_clear_summary(move || invoke(PluginAction::ClearSummary));
    let invoke = dispatch.clone();
    device.on_plugin_update_skip(move |id, version| {
        invoke(PluginAction::Skip(id.to_string(), version.to_string()))
    });
    let invoke = dispatch.clone();
    device.on_plugin_update_open_changelog(move |url| {
        invoke(PluginAction::Changelog(url.to_string()))
    });
    let invoke = dispatch.clone();
    device.on_plugin_update_apply_now(move |id| invoke(PluginAction::ApplyNow(id.to_string())));
    device.on_plugin_rollback(move |id, version| {
        dispatch(PluginAction::Rollback(id.to_string(), version.to_string()))
    });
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
    open_notes_url(window, url)
}

fn open_notes_url(window: &AppWindow, url: &str) -> io::Result<()> {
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

fn apply_installed_plugins<'a>(
    device: &Device,
    installed: impl IntoIterator<Item = &'a InstalledPlugin>,
    mut decorate: impl FnMut(&InstalledPlugin, &mut InstalledPluginRow),
) {
    let nav_items: Vec<_> = device.get_plugin_nav_items().iter().collect();
    let installed: Vec<InstalledPluginRow> = installed
        .into_iter()
        .map(|item| {
            let display_name = item
                .name
                .clone()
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
            let mut row = InstalledPluginRow {
                id: item.id.as_str().into(),
                name: display_name.into(),
                version: item.version.as_str().into(),
                kind: item.kind.as_str().into(),
                trust: trust_label(&item.trust_tier).into(),
                permissions: format_permissions(&item.permissions).into(),
                consent_summary: consent_summary.into(),
                slot_hint: slot_hint.into(),
                enabled: item.enabled,
                has_action,
                action_label: action_label.into(),
                sidebar_view_id: sidebar_view_id.into(),
                error: item.error.as_deref().unwrap_or_default().into(),
                rollback_version: item.previous_version.as_deref().unwrap_or_default().into(),
                ..Default::default()
            };
            decorate(item, &mut row);
            row
        })
        .collect();
    sync_registry_installed_state(device, &installed);
    sync_model(&device.get_installed_plugins(), installed, |next| {
        device.set_installed_plugins(next)
    });
}

fn apply_local_items(device: &Device, allowed: bool, items: Vec<LocalPlugin>) {
    if device.get_local_allowed() != allowed {
        device.set_local_allowed(allowed);
    }
    let nav_items: Vec<_> = device.get_plugin_nav_items().iter().collect();
    let items: Vec<LocalPluginRow> = items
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

    sync_model(&device.get_local_items(), items, |next| {
        device.set_local_items(next)
    });
}

fn render_plugin_row(row: &mut InstalledPluginRow, queue: &PluginUpdateQueue, id: &str) {
    let task = queue.task_index(id).map(|index| &queue.tasks[index]);
    let state = task
        .map(|task| task.label(&queue.guards))
        .unwrap_or_default();
    row.update_state = state.into();
    row.busy = task.is_some_and(PluginTask::busy);
    let (received, total) = task.map(|task| task.progress).unwrap_or_default();
    row.update_progress = if total == 0 {
        0.0
    } else {
        received.min(total) as f32 / total as f32
    };
    row.update_progress_text = match state {
        "downloading" if total > 0 => format!("{:.0}%", row.update_progress * 100.0),
        "downloading" => "正在下载…".into(),
        "staging" if task.is_some_and(|task| matches!(task.state, PluginTaskState::Cancelling)) => {
            "正在取消…".into()
        }
        "staging" => "正在校验并写入…".into(),
        "activating" => "正在应用…".into(),
        _ => String::new(),
    }
    .into();
    row.update_error = match task.map(|task| &task.state) {
        Some(PluginTaskState::Failed(error)) => error.as_str(),
        _ => queue
            .notices
            .get(id)
            .map(String::as_str)
            .unwrap_or_default(),
    }
    .into();
}

fn render_plugin_counts(device: &Device) {
    let (available, reapproval) = device
        .get_installed_plugins()
        .iter()
        .filter(|row| !row.update_version.is_empty() && !row.update_skipped)
        .fold((0, 0), |(available, reapproval), row| {
            (
                available + 1,
                reapproval + i32::from(row.update_requires_reapproval),
            )
        });
    device.set_plugin_update_available_count(available);
    device.set_plugin_update_reapproval_count(reapproval);
    device.set_plugin_update_count(if device.get_plugin_update_banner_dismissed() {
        0
    } else {
        available
    });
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

/// 原地同步插件市场列表。
fn sync_registry_rows(device: &Device, rows: Vec<RegistryRow>) {
    sync_model(&device.get_registry_items(), rows, |next| {
        device.set_registry_items(next)
    });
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
        .map(|key| permission_label(key))
        .collect();
    format!("权限：{}", labels.join("、"))
}

fn permission_label(key: &str) -> &str {
    match key {
        "read_state" => "读取设备状态",
        "set_performance" => "切换性能模式",
        "set_conservation" => "切换电池养护",
        "game_discovery_read" => "只读访问已允许的游戏库",
        other => other,
    }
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

    #[test]
    fn offline_plugin_preview_updates_and_rolls_back_in_place() {
        use i_slint_backend_testing::mock_elapsed_time;

        const SCANNER: &str = "game-library-scanner";
        const POWER: &str = "power-assistant";
        const BROKEN: &str = "broken-demo";
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        bind_plugin_update_preview(&window).unwrap();
        let installed = device.get_installed_plugins();
        let registry = device.get_registry_items();
        let nav = device.get_plugin_nav_items();
        let row = |id: &str| installed.iter().find(|row| row.id == id).unwrap();
        assert_eq!(installed.row_count(), 4);
        assert_eq!(registry.row_count(), 4);
        assert_eq!(nav.row_count(), 1);
        assert!(device.get_connected());
        assert!(device.get_mock());
        device.invoke_set_auto_check_update(false);
        assert!(!device.get_auto_check_update());
        assert!(device.get_auto_check_plugin_update());
        mock_elapsed_time(Duration::from_millis(1499));
        assert_eq!(device.get_plugin_update_count(), 0);
        mock_elapsed_time(Duration::from_millis(1));
        assert_eq!(device.get_plugin_update_count(), 3);
        assert_eq!(device.get_plugin_update_reapproval_count(), 1);
        device.invoke_plugin_update_dismiss_banner();
        assert_eq!(device.get_plugin_update_count(), 0);
        device.invoke_plugin_check_updates();
        assert_eq!(device.get_plugin_update_count(), 3);
        let changelog = row(SCANNER).update_changelog_url;
        assert!(legion_update::valid_plugin_changelog_url(&changelog));
        device.invoke_plugin_update_open_changelog(changelog);
        assert!(device.get_notice().contains("仅供预览"));

        device.invoke_plugin_update_one(SCANNER.into(), false);
        mock_elapsed_time(PREVIEW_TICK);
        assert_eq!(row(SCANNER).update_progress_text, "20%");
        device.invoke_plugin_update_cancel(SCANNER.into());
        assert!(row(SCANNER).update_state.is_empty());
        assert_eq!(row(SCANNER).version, "1.9.0");

        device.invoke_plugin_update_all();
        assert_eq!(device.get_plugin_batch_total(), 2);
        assert!(row(SCANNER).busy && row(PREVIEW_VIEW_PLUGIN).busy);
        assert!(!row(POWER).busy && row(POWER).update_state.is_empty());
        assert!(!device.get_registry_busy());
        device.invoke_installed_plugin_toggle(POWER.into(), false);
        assert!(!row(POWER).enabled);
        device.invoke_select_plugin_view(PREVIEW_VIEW_PLUGIN.into(), PREVIEW_VIEW_ID.into());
        assert_eq!(device.get_page(), Page::PluginView);
        let controls = device.get_active_plugin_view().controls;

        for _ in 0..8 {
            mock_elapsed_time(PREVIEW_TICK);
        }
        assert_eq!(row(SCANNER).version, "2.0.0");
        assert_eq!(row(PREVIEW_VIEW_PLUGIN).version, "1.0.0");
        assert_eq!(row(PREVIEW_VIEW_PLUGIN).update_state, "pending-activation");
        assert_eq!(device.get_plugin_view_pending_version(), "1.2.0");
        assert_eq!(device.get_plugin_batch_done(), 1);
        device.set_page(Page::Plugins);
        for _ in 0..2 {
            mock_elapsed_time(PREVIEW_TICK);
        }
        assert_eq!(row(PREVIEW_VIEW_PLUGIN).version, "1.2.0");
        assert_eq!(controls.row_data(0).unwrap().text_value, "v1.2.0");
        assert_eq!(controls, device.get_active_plugin_view().controls);
        assert!(device.get_plugin_view_pending_version().is_empty());
        assert_eq!(device.get_plugin_batch_summary(), "已更新 2 个插件");
        device.invoke_plugin_update_clear_summary();
        assert!(device.get_plugin_batch_summary().is_empty());
        assert_eq!(device.get_plugin_update_count(), 1);

        device.invoke_plugin_update_one(POWER.into(), false);
        assert!(!row(POWER).busy);
        device.invoke_plugin_update_skip(POWER.into(), "2.0.0".into());
        assert!(row(POWER).update_skipped);
        assert_eq!(device.get_plugin_update_count(), 0);
        device.invoke_plugin_check_updates();
        assert_eq!(device.get_plugin_update_count(), 0);
        device.invoke_plugin_update_one(POWER.into(), true);
        for _ in 0..8 {
            mock_elapsed_time(PREVIEW_TICK);
        }
        assert_eq!(row(POWER).version, "2.0.0");
        assert!(row(POWER).enabled);

        device.invoke_installed_plugin_toggle(BROKEN.into(), true);
        assert!(!row(BROKEN).enabled);
        device.invoke_plugin_rollback(BROKEN.into(), "1.9.0".into());
        assert_eq!(row(BROKEN).version, "1.9.0");
        assert!(row(BROKEN).error.is_empty());
        assert!(row(BROKEN).rollback_version.is_empty());
        device.invoke_installed_plugin_toggle(BROKEN.into(), true);
        assert!(row(BROKEN).enabled);
        let market = registry.iter().find(|row| row.id == BROKEN).unwrap();
        assert_eq!(market.installed_version, "1.9.0");
        assert!(market.installed_enabled);
        assert_eq!(installed, device.get_installed_plugins());
        assert_eq!(registry, device.get_registry_items());
        assert_eq!(nav, device.get_plugin_nav_items());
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
            plugin_update_queue: Default::default(),
            plugin_check: Default::default(),
            working: Default::default(),
            entered_library: Default::default(),
            was_on_plugins_page: Default::default(),
            was_connected: Default::default(),
            loaded_local: Default::default(),
            local_allow_rollback: Default::default(),
            granting: Default::default(),
            rescan_requested: Default::default(),
            update_timer: Default::default(),
            output,
            incoming,
        })
    }

    fn apply_local_plugins(device: &Device, status: LocalPlugins) {
        test_controls().apply_local_result(device, status, 0);
    }

    fn installed_plugin(id: &str) -> InstalledPlugin {
        InstalledPlugin {
            id: id.into(),
            kind: "event".into(),
            version: "1.0.0".into(),
            permissions: vec!["read_state".into()],
            ui_slots: vec!["sidebar".into()],
            ..Default::default()
        }
    }

    fn plugin_catalog(version: &str, plugins: &[(&str, &[&str])]) -> Catalog {
        let plugins = plugins.iter().map(|(id, permissions)| serde_json::json!({
            "id": id, "name": id, "trust_tier": "official", "publisher": "Test", "author": "Test",
            "summary": "测试插件", "kind": "event", "repo_url": "", "latest_version": version,
            "releases": [{
                "version": version, "min_host_version": HOST_VERSION, "max_host_version": HOST_VERSION,
                "min_app_version": "0.0.0", "platforms": [], "declared_permissions": permissions,
                "summary": "测试更新", "ui_slots": ["sidebar"], "archive_asset": "", "archive_url": "",
                "archive_size": 1, "archive_sha256": "", "package_manifest_url": "", "package_sig_url": "",
                "changelog_url": ""
            }]
        })).collect::<Vec<_>>();
        serde_json::from_value(serde_json::json!({
            "schema_version": 1, "registry": "LegionRustOfficialPlugins", "generated_at": "test",
            "key_id": "test", "plugins": plugins
        }))
        .unwrap()
    }

    fn update_queue(ids: &[&str]) -> PluginUpdateQueue {
        PluginUpdateQueue {
            installed: ids
                .iter()
                .map(|id| (id.to_string(), installed_plugin(id)))
                .collect(),
            guards: PluginGuards {
                connected: true,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn predicts_catalog_scope_expansion() {
        let installed = installed_plugin("alpha");
        let original = installed.permissions.clone();
        assert!(plugin_scope_changes(&installed, "event", &original, &[]).is_empty());
        assert!(
            plugin_scope_changes(&installed, "event", &original, &installed.ui_slots).is_empty()
        );
        let added = [original[0].clone(), "set_performance".into()];
        assert_eq!(
            plugin_scope_changes(&installed, "event", &added, &[]),
            "新增权限：切换性能模式"
        );
        assert!(
            plugin_scope_changes(&installed, "plugin", &original, &[]).contains("插件类型变更")
        );
        assert_eq!(
            plugin_scope_changes(
                &installed,
                "event",
                &original,
                &["sidebar".into(), "extra".into()]
            ),
            "新增界面槽位：extra"
        );
    }

    #[test]
    fn skipping_and_dismissing_only_hide_the_intended_reminders() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        let controls = test_controls();
        controls
            .plugin_update_queue
            .replace(update_queue(&["alpha"]));
        controls.apply_catalog(
            &device,
            plugin_catalog("2.0.0", &[("alpha", &["read_state"])]),
        );
        let rows = device.get_installed_plugins();
        assert_eq!(device.get_plugin_update_count(), 1);
        controls.skip_plugin_version(&device, "alpha", "2.0.0");
        assert_eq!(device.get_plugin_update_count(), 0);
        assert!(rows.row_data(0).unwrap().update_skipped);
        controls.apply_catalog(
            &device,
            plugin_catalog("3.0.0", &[("alpha", &["read_state", "set_performance"])]),
        );
        assert_eq!(device.get_plugin_update_count(), 1);
        assert_eq!(device.get_plugin_update_reapproval_count(), 1);
        assert!(!rows.row_data(0).unwrap().update_skipped);
        device.set_plugin_update_banner_dismissed(true);
        render_plugin_counts(&device);
        assert_eq!(device.get_plugin_update_count(), 0);
        assert_eq!(device.get_plugin_update_available_count(), 1);
        assert_eq!(rows.row_data(0).unwrap().update_version, "3.0.0");
        assert_eq!(rows, device.get_installed_plugins());
    }

    #[test]
    fn silent_checks_wait_for_games_and_back_off_to_one_hour() {
        assert_eq!(
            plugin_check_readiness(true, Some(false), true),
            CheckReadiness::Skip
        );
        assert_eq!(
            plugin_check_readiness(false, Some(true), true),
            CheckReadiness::Skip
        );
        assert_eq!(
            plugin_check_readiness(true, None, true),
            CheckReadiness::Wait
        );
        assert_eq!(
            plugin_check_readiness(true, Some(true), false),
            CheckReadiness::Wait
        );
        assert_eq!(
            plugin_check_readiness(true, Some(true), true),
            CheckReadiness::Start
        );
        let now = Instant::now();
        let mut check = PluginCheck::default();
        for minutes in [15, 30, 60, 60] {
            check.back_off(now);
            assert_eq!(
                check.retry_at,
                Some(now + Duration::from_secs(minutes * 60))
            );
        }
    }

    #[test]
    fn plugin_download_marks_only_its_rows_busy_and_reuses_models() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        let controls = test_controls();
        controls
            .plugin_update_queue
            .replace(update_queue(&["alpha", "beta"]));
        controls.apply_catalog(
            &device,
            plugin_catalog("2.0.0", &[("alpha", &[]), ("beta", &[])]),
        );
        let installed = device.get_installed_plugins();
        let registry = device.get_registry_items();
        let catalog = controls.catalog.borrow().clone().unwrap();
        let mut queue = controls.plugin_update_queue.borrow_mut();
        let target = PluginVersionRef {
            id: "alpha".into(),
            version: "2.0.0".into(),
            approve_scope: false,
        };
        assert!(queue.enqueue(PluginTask::new(
            target.clone(),
            Some(catalog.clone()),
            false
        )));
        assert!(!queue.enqueue(PluginTask::new(target, Some(catalog), false)));
        let _download = queue.next_download().unwrap();
        drop(queue);
        controls.render_queue(&device);
        controls.handle_plugin_event(&device, PluginEvent::Progress("alpha".into(), 1, 4));
        assert!(installed.row_data(0).unwrap().busy && registry.row_data(0).unwrap().busy);
        assert_eq!(installed.row_data(0).unwrap().update_progress_text, "25%");
        assert!(!installed.row_data(1).unwrap().busy && !registry.row_data(1).unwrap().busy);
        assert!(!device.get_registry_busy());
        assert_eq!(installed, device.get_installed_plugins());
        assert_eq!(registry, device.get_registry_items());
    }

    #[test]
    fn batch_limits_downloads_skips_expansions_and_retries_only_failed_items() {
        let mut queue = update_queue(&["alpha", "beta", "gamma", "expanded", "skipped"]);
        queue.skipped.insert("skipped".into(), "2.0.0".into());
        let catalog = Arc::new(plugin_catalog(
            "2.0.0",
            &[
                ("alpha", &[]),
                ("beta", &[]),
                ("gamma", &[]),
                ("expanded", &["set_performance"]),
                ("skipped", &[]),
            ],
        ));
        assert!(queue.enqueue_batch(&catalog, &[], false));
        assert!(!queue.enqueue_batch(&catalog, &[], false));
        assert_eq!(queue.batch.total, 3);
        let first = queue.next_download().unwrap();
        let second = queue.next_download().unwrap();
        assert!(queue.next_download().is_none());
        assert_eq!(first.1, "alpha");
        drop(first);
        queue.finish(0, Err("失败".into()));
        assert_eq!(queue.next_download().unwrap().1, "gamma");
        drop(second);
        queue.tasks[1].state = PluginTaskState::Staged;
        assert!(queue.next_activation().is_none());
        queue.tasks[2].state = PluginTaskState::Staged;
        let Some(PluginActivation::Install(items)) = queue.next_activation() else {
            panic!("expected batch activation")
        };
        assert_eq!(
            items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["beta", "gamma"]
        );
        assert!(items.iter().all(|item| !item.approve_scope));
        queue.finish(2, Ok(()));
        queue.finish(1, Ok(()));
        assert_eq!((queue.batch.done, queue.batch.failed), (3, 1));
        assert!(queue.enqueue_batch(&catalog, &[], true));
        assert_eq!(queue.tasks.len(), 1);
        assert_eq!(queue.tasks[0].target.id, "alpha");
    }

    #[test]
    fn game_and_plugin_view_gate_downloads_and_activation() {
        let mut queue = update_queue(&["alpha"]);
        let catalog = Arc::new(plugin_catalog("2.0.0", &[("alpha", &[])]));
        assert!(queue.enqueue_batch(&catalog, &[], false));
        queue.guards.game = true;
        assert_eq!(queue.tasks[0].label(&queue.guards), "paused-game");
        assert!(queue.next_download().is_none());
        queue.guards.game = false;
        let _download = queue.next_download().unwrap();
        queue.tasks[0].state = PluginTaskState::Staged;
        queue.guards.view = Some("alpha".into());
        assert_eq!(queue.tasks[0].label(&queue.guards), "pending-activation");
        assert!(queue.next_activation().is_none());
        queue.tasks[0].apply_now = true;
        queue.guards.game = true;
        assert!(queue.next_activation().is_none());
        queue.guards.game = false;
        assert!(matches!(
            queue.next_activation(),
            Some(PluginActivation::Install(_))
        ));
        queue.tasks[0].state = PluginTaskState::Staged;
        queue.tasks[0].apply_now = false;
        queue.guards.view = Some("beta".into());
        assert!(matches!(
            queue.next_activation(),
            Some(PluginActivation::Install(_))
        ));
    }

    #[test]
    fn cancelling_keeps_in_flight_activation_and_releases_remaining_work() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        let controls = test_controls();
        let mut queue = update_queue(&["alpha", "beta", "gamma", "delta"]);
        let catalog = Arc::new(plugin_catalog(
            "2.0.0",
            &[
                ("alpha", &[]),
                ("beta", &[]),
                ("gamma", &[]),
                ("delta", &[]),
            ],
        ));
        assert!(queue.enqueue_batch(&catalog, &[], false));
        let (_, id, mut stop, _permit) = queue.next_download().unwrap();
        assert_eq!(id, "alpha");
        queue.tasks[1].state = PluginTaskState::Staging;
        queue.tasks[2].state = PluginTaskState::Activating;
        for index in (0..queue.tasks.len()).rev() {
            queue.cancel(index);
        }
        assert_eq!(stop.try_recv(), Ok(()));
        controls.plugin_update_queue.replace(queue);
        controls.handle_plugin_event(
            &device,
            PluginEvent::Staged("alpha".into(), Err("已取消。".into())),
        );
        controls.handle_plugin_event(&device, PluginEvent::Staged("beta".into(), Ok(())));
        let queue = controls.plugin_update_queue.borrow();
        assert_eq!(
            (queue.batch.done, queue.batch.cancelled, queue.batch.failed),
            (3, 3, 0)
        );
        assert_eq!(queue.tasks.len(), 1);
        assert!(matches!(queue.tasks[0].state, PluginTaskState::Activating));
    }

    #[test]
    fn overlapping_snapshots_do_not_overwrite_unrelated_plugin_mutations() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        let controls = test_controls();
        controls
            .plugin_update_queue
            .replace(update_queue(&["alpha", "beta"]));
        let alpha = installed_plugin("alpha");
        let beta = installed_plugin("beta");
        let new_alpha = InstalledPlugin {
            version: "2.0.0".into(),
            ..alpha.clone()
        };
        let enabled_beta = InstalledPlugin {
            enabled: true,
            ..beta.clone()
        };
        let snapshot = |alpha, beta| LocalPlugins {
            installed: vec![alpha, beta],
            ..Default::default()
        };
        controls.apply_installed_result(
            &device,
            snapshot(new_alpha, beta.clone()),
            &["alpha".into()],
        );
        controls.apply_installed_result(
            &device,
            snapshot(alpha.clone(), enabled_beta),
            &["beta".into()],
        );
        controls.apply_local_result(&device, snapshot(alpha, beta), 0);
        let rows = device.get_installed_plugins();
        assert_eq!(rows.row_data(0).unwrap().version, "2.0.0");
        assert!(rows.row_data(1).unwrap().enabled);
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
                previous_version: None,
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
    fn leaving_plugins_page_clears_completed_summary_only_without_failures() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let device = window.global::<Device>();
        let controls = test_controls();

        for failed in [0, 1] {
            controls.plugin_update_queue.borrow_mut().batch = PluginBatch {
                total: 2,
                done: 2,
                failed,
                ..Default::default()
            };
            device.set_page(Page::Plugins);
            controls.render_queue(&device);
            controls.poll(&window);
            let summary = device.get_plugin_batch_summary();
            assert!(!summary.is_empty());

            device.set_page(Page::Settings);
            controls.poll(&window);
            let expected = if failed == 0 { "" } else { summary.as_str() };
            assert_eq!(device.get_plugin_batch_summary(), expected);
            controls.render_queue(&device);
            assert_eq!(device.get_plugin_batch_summary(), expected);
            assert_eq!(
                controls.plugin_update_queue.borrow().batch.summary_cleared,
                failed == 0
            );
        }

        let mut queue = controls.plugin_update_queue.borrow_mut();
        queue.batch = PluginBatch {
            total: 1,
            ..Default::default()
        };
        queue.enqueue(PluginTask::new(
            PluginVersionRef {
                id: "working".into(),
                version: "2.0.0".into(),
                approve_scope: false,
            },
            None,
            true,
        ));
        assert!(queue.batch_running());
        drop(queue);
        device.set_page(Page::Plugins);
        controls.poll(&window);
        device.set_page(Page::Settings);
        controls.poll(&window);
        assert!(!controls.plugin_update_queue.borrow().batch.summary_cleared);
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
                previous_version: None,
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
