use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
    sync::{Arc, mpsc},
    thread,
};

use legion_app::{Client, LocalPluginAction};
use legion_common::{
    game_scheduler::GameSchedulerPhase,
    plugin_discovery::{CustomDirectory, LocalPlugins, ScanResult, Settings, Source},
};
use legion_hal::backends::app_data;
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
    Win32::UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW},
    w,
};

use crate::{
    AppWindow, Device, LibraryDirectory, LibraryPath, LibrarySource, LocalPluginRow, Page,
    RegistryRow, ReleaseAction, bindings::model, game_scheduler_editor::status, window::hwnd,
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
    Check,
    Download(Update),
    Launch(PreparedInstaller),
    Catalog,
    Install(Arc<Catalog>, String),
    Settings(String, Option<SettingsEdit>),
    Scan,
    Local(LocalPluginAction),
}

enum Output {
    Update(Option<Update>),
    Prepared(PreparedInstaller),
    Launched,
    Catalog(Catalog),
    Settings(String, Settings),
    Scan(ScanResult),
    Local(LocalPlugins),
}

impl Job {
    async fn run(self, mock: bool) -> Result {
        let work = async {
            Ok::<_, Box<dyn std::error::Error>>(match self {
                Self::Check => Output::Update(Downloads::new()?.check_update(APP_VERSION).await?),
                Self::Download(update) => {
                    let bytes = Downloads::new()?
                        .download_installer(&update, APP_VERSION)
                        .await?;
                    Output::Prepared(legion_update::stage_installer(
                        &app_data::product_data()?,
                        update,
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
                    installer.launch(APP_VERSION)?;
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
                    if current.version.as_deref() == Some(&version) {
                        return Ok(Output::Settings(id, current));
                    }
                    legion_update::install_plugin(&app_data::product_data()?, &package)?;
                    let settings = client.plugin_install_local(id.clone(), version).await?;
                    Output::Settings(id, settings)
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
                    Output::Settings(id, settings)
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

pub(crate) struct Controls {
    mock: bool,
    update: RefCell<Option<Update>>,
    installer: RefCell<Option<PreparedInstaller>>,
    catalog: RefCell<Option<Arc<Catalog>>>,
    working: RefCell<[Option<oneshot::Sender<()>>; 4]>,
    entered_library: Cell<bool>,
    was_connected: Cell<bool>,
    output: mpsc::Sender<(usize, Result)>,
    incoming: mpsc::Receiver<(usize, Result)>,
}

impl Controls {
    fn start(&self, device: &Device, slot: usize, job: Job, message: &str) {
        let mut working = self.working.borrow_mut();
        if working[slot].is_some() {
            return;
        }
        let (cancel, stop) = oneshot::channel();
        let output = self.output.clone();
        let mock = self.mock;
        let worker = thread::Builder::new()
            .name("legion-ui-release".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| error.to_string())
                    .and_then(|runtime| {
                        runtime.block_on(async {
                            tokio::select! {
                                biased;
                                _ = stop => Err("已取消。".into()),
                                result = job.run(mock) => result,
                            }
                        })
                    });
                let _ = output.send((slot, result));
            });
        if let Err(error) = worker {
            self.message(device, slot, &error.to_string());
            return;
        }
        working[slot] = Some(cancel);
        self.message(device, slot, message);
        match slot {
            RELEASE => device.set_release_busy(true),
            REGISTRY => device.set_registry_busy(true),
            LOCAL => device.set_local_busy(true),
            _ => device.set_library_scan_busy(true),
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

    pub(crate) fn poll(&self, window: &AppWindow) {
        let device = window.global::<Device>();
        let in_library = device.get_page() == Page::Plugins && device.get_connected();
        let was_in_library = self.entered_library.replace(in_library);
        let connected = device.get_connected();
        let was_connected = self.was_connected.replace(connected);
        if (connected && !was_connected) || (in_library && !was_in_library) {
            self.start(
                &device,
                REGISTRY,
                Job::Settings(device.get_library_target().to_string(), None),
                "正在读取插件状态…",
            );
        }
        if in_library && !was_in_library {
            self.start(
                &device,
                LOCAL,
                Job::Local(LocalPluginAction::Status),
                "正在读取本地插件…",
            );
        }
        for (slot, result) in self.incoming.try_iter() {
            self.working.borrow_mut()[slot] = None;
            match slot {
                RELEASE => device.set_release_busy(false),
                REGISTRY => device.set_registry_busy(false),
                LOCAL => device.set_local_busy(false),
                _ => device.set_library_scan_busy(false),
            }
            match result {
                Ok(Output::Update(update)) => {
                    device.set_release_available(update.is_some());
                    let status = update.as_ref().map_or_else(
                        || format!("当前版本 {APP_VERSION} 已是最新。"),
                        |value| format!("发现新版本 {}（当前 {APP_VERSION}）。", value.version()),
                    );
                    self.message(&device, RELEASE, &status);
                    self.update.replace(update);
                }
                Ok(Output::Prepared(installer)) => {
                    self.message(
                        &device,
                        RELEASE,
                        &format!("{} 安装包已下载并校验。", installer.version()),
                    );
                    self.installer.replace(Some(installer));
                    device.set_release_prepared(true);
                }
                Ok(Output::Launched) => {
                    let _ = slint::quit_event_loop();
                }
                Ok(Output::Catalog(catalog)) => {
                    let rows = catalog
                        .plugins()
                        .iter()
                        .filter(|plugin| plugin.kind == "game_discovery")
                        .filter_map(|plugin| {
                            let (_, version) =
                                catalog.compatible(&plugin.id, HOST_VERSION, APP_VERSION)?;
                            Some(RegistryRow {
                                id: plugin.id.as_str().into(),
                                name: plugin.name.as_str().into(),
                                version: version.version.as_str().into(),
                                summary: plugin.summary.as_str().into(),
                                trust: if plugin.trust_tier == "official" {
                                    "官方签名"
                                } else {
                                    "社区审核签名"
                                }
                                .into(),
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
                    device.set_registry_items(slint::ModelRc::new(slint::VecModel::from(rows)));
                    self.catalog.replace(Some(Arc::new(catalog)));
                }
                Ok(Output::Settings(id, settings)) => {
                    if device.get_library_target() == id {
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
                    device
                        .set_library_pending(slint::ModelRc::new(slint::VecModel::from(remaining)));
                    self.message(&device, REGISTRY, "");
                }
                Ok(Output::Scan(report)) => show_scan(&device, &report),
                Ok(Output::Local(status)) => {
                    device.set_local_allowed(status.allowed);
                    let items = status
                        .items
                        .into_iter()
                        .map(|item| LocalPluginRow {
                            id: item.id.into(),
                            version: item.version.into(),
                            permissions: if item.permissions == [PERMISSION] {
                                "权限：只读游戏库"
                            } else {
                                "权限未知"
                            }
                            .into(),
                            fingerprint: item.fingerprint.unwrap_or_default().into(),
                            file_count: item.file_count as i32,
                            enabled: item.enabled,
                            error: item.error.unwrap_or_default().into(),
                        })
                        .collect::<Vec<_>>();
                    let target = device.get_library_target();
                    if target != SCANNER
                        && !items.iter().any(|item| item.id == target && item.enabled)
                    {
                        device.invoke_library_configure(SCANNER.into());
                    }
                    device.set_local_items(slint::ModelRc::new(slint::VecModel::from(items)));
                    self.message(&device, LOCAL, "");
                }
                Err(error) => self.message(&device, slot, &error),
            }
        }
    }

    fn change(&self, device: &Device, id: &str, edit: impl FnOnce(&mut Settings) + Send + 'static) {
        self.start(
            device,
            REGISTRY,
            Job::Settings(id.into(), Some(Box::new(edit))),
            "正在保存插件设置…",
        );
    }
}

pub(crate) fn bind(window: &AppWindow, mock: bool) -> Rc<Controls> {
    let (output, incoming) = mpsc::channel();
    let controls = Rc::new(Controls {
        mock,
        update: Default::default(),
        installer: Default::default(),
        catalog: Default::default(),
        working: Default::default(),
        entered_library: Default::default(),
        was_connected: Default::default(),
        output,
        incoming,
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
            ReleaseAction::Check if !device.get_release_busy() => {
                control.installer.take();
                device.set_release_prepared(false);
                control.start(&device, RELEASE, Job::Check, "正在检查更新…");
            }
            ReleaseAction::Download => {
                if let Some(update) = control.update.borrow().clone() {
                    control.start(
                        &device,
                        RELEASE,
                        Job::Download(update),
                        "正在下载并校验安装包…",
                    );
                }
            }
            ReleaseAction::Install if !device.get_release_busy() => {
                if confirm(
                    &window,
                    "启动安装程序会请求管理员权限，并在启动成功后关闭当前界面。现在安装？",
                ) && let Some(installer) = control.installer.take()
                {
                    device.set_release_prepared(false);
                    control.start(
                        &device,
                        RELEASE,
                        Job::Launch(installer),
                        "正在确认游戏状态并启动安装…",
                    );
                }
            }
            ReleaseAction::Cancel => {
                if let Some(signal) = control.working.borrow_mut()[RELEASE].take() {
                    let _ = signal.send(());
                }
            }
            ReleaseAction::Catalog => {
                control.start(&device, REGISTRY, Job::Catalog, "正在下载并验签插件目录…")
            }
            ReleaseAction::LibraryRefresh => control.start(
                &device,
                REGISTRY,
                Job::Settings(device.get_library_target().to_string(), None),
                "正在读取插件状态…",
            ),
            ReleaseAction::Scan => control.start(&device, SCAN, Job::Scan, "正在扫描游戏库…"),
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
                render_settings(&device, &Settings::default());
                device.set_library_target(id.clone());
                control.start(
                    &device,
                    REGISTRY,
                    Job::Settings(id.to_string(), None),
                    "正在读取插件状态…",
                );
            }
        }
    });
    let bind_local = |view: Weak<AppWindow>, controls: Rc<Controls>| {
        move |action: LocalPluginAction, message: &str| {
            if let Some(window) = view.upgrade() {
                controls.start(
                    &window.global::<Device>(),
                    LOCAL,
                    Job::Local(action),
                    message,
                );
            }
        }
    };
    let local = bind_local(window.as_weak(), controls.clone());
    device.on_local_allow(move |allow| local(LocalPluginAction::Allow(allow), "正在保存侧载设置…"));
    let local = bind_local(window.as_weak(), controls.clone());
    let handle = window.as_weak();
    device.on_local_import(move || {
        if let Some(window) = handle.upgrade()
            && let Some(path) = pick_directory(&window)
        {
            local(LocalPluginAction::Import(path), "正在校验并导入本地插件…");
        }
    });
    let local = bind_local(window.as_weak(), controls.clone());
    device.on_local_toggle(move |id, fingerprint, enable| {
        if enable {
            local(
                LocalPluginAction::Approve {
                    id: id.to_string(),
                    fingerprint: fingerprint.to_string(),
                },
                "请在后台服务的授权窗口中核对指纹并确认。",
            );
        } else {
            local(LocalPluginAction::Revoke(id.to_string()), "正在撤销授权…");
        }
    });
    let local = bind_local(window.as_weak(), controls.clone());
    let handle = window.as_weak();
    device.on_local_remove(move |id| {
        if let Some(window) = handle.upgrade()
            && confirm(&window, &format!("卸载本地插件 {id} 并清除批准指纹？"))
        {
            local(
                LocalPluginAction::Remove(id.to_string()),
                "正在卸载本地插件…",
            );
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
                "正在下载并验签插件…",
            );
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
        if let (Some(window), Some(source)) = (view.upgrade(), parse_source(source.as_str()))
            && (!approve || confirm(&window, &format!("授权插件 {id} 读取此目录？\n\n{path}")))
        {
            let device = window.global::<Device>();
            if device
                .get_library_pending()
                .iter()
                .any(|row| row.plugin == id && row.source == source.as_str() && row.path == path)
            {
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
    });
    controls
}

fn render_settings(device: &Device, settings: &Settings) {
    device.set_library_version(settings.version.as_deref().unwrap_or_default().into());
    device.set_library_enabled(settings.enabled);
    device.set_library_auto_scan(settings.scan_on_open);
    device.set_library_sources(slint::ModelRc::new(slint::VecModel::from(
        settings
            .sources
            .iter()
            .map(|(&source, &enabled)| LibrarySource {
                id: source.as_str().into(),
                name: source_name(source).into(),
                enabled,
            })
            .collect::<Vec<_>>(),
    )));
    device.set_library_directories(slint::ModelRc::new(slint::VecModel::from(
        settings
            .custom_directories
            .iter()
            .map(|directory| LibraryDirectory {
                path: directory.path.as_str().into(),
                enabled: directory.enabled,
            })
            .collect::<Vec<_>>(),
    )));
}

pub(crate) fn show_scan(device: &Device, report: &ScanResult) {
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
    device.set_library_errors(model(report.errors.iter().map(|issue| {
        format!(
            "{} · {}：{}",
            issue.plugin_id,
            source_name(issue.source),
            issue.message
        )
        .into()
    })));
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
    device.set_library_pending(slint::ModelRc::new(slint::VecModel::from(pending)));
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

pub(crate) fn confirm(window: &AppWindow, message: &str) -> bool {
    let text = message.encode_utf16().chain([0]).collect::<Vec<_>>();
    unsafe {
        MessageBoxW(
            hwnd(window).unwrap_or_default(),
            text.as_ptr(),
            w!("Legion Rust"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING,
        ) == IDYES
    }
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
