#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod game_runtime;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod overlay_runtime;
#[cfg(windows)]
mod tray;

#[cfg(windows)]
mod windows {
    use std::{collections::BTreeSet, path::PathBuf, sync::Arc};
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

    use crate::{
        game_runtime::{MockPower, Runtime as GameRuntime, SchedulerHandle},
        host::Host,
        overlay_runtime::{Handle as OverlayHandle, Runtime as OverlayRuntime},
        tray::{Desktop, Tray, TrayAction},
    };
    use legion_common::{Snapshot, Trigger};
    use legion_device::{Quirks, WindowsHardware};
    use legion_hal::{
        Hardware, MockHardware,
        backends::{app_data, interactive_user},
    };
    use legion_ipc::{Endpoint, Handler, Server};
    use legion_plugin::{Manager, PluginError};
    use legion_protocol::{ApiError, Call, Outcome};
    use legion_service::game_scheduler::InteractiveGameFiles;
    use legion_service::overlay_config::OverlayFiles;
    use legion_service::plugin_discovery::{Error as DiscoveryError, Registry};
    use legion_service::{
        AutomationEvent, ControlOrigin, LegionService, Pipelines, TelemetryDemand,
    };
    use tokio::sync::Notify;
    use tokio::sync::{Mutex, broadcast, mpsc, oneshot, watch};

    struct Agent<H> {
        service: Arc<LegionService<H>>,
        plugins: Arc<Mutex<Manager>>,
        pipelines: Arc<Mutex<Pipelines>>,
        games: watch::Sender<Vec<String>>,
        automation_path: PathBuf,
        host: Mutex<Host>,
        scheduler: Option<SchedulerHandle>,
        overlay: OverlayHandle,
        session_stop: Arc<Notify>,
        discoveries: Arc<Registry>,
        registry_mutation: Mutex<()>,
    }

    impl<H: Hardware> Handler for Agent<H> {
        fn subscribe(
            &self,
            poll_gpu: bool,
            gpu_processes: bool,
        ) -> (watch::Receiver<Snapshot>, impl Send) {
            let demand = match (poll_gpu, gpu_processes) {
                (true, true) => TelemetryDemand::full(),
                (true, false) => TelemetryDemand::dashboard(),
                (false, _) => TelemetryDemand::passive(),
            };
            self.service.subscribe_telemetry(demand)
        }

        fn on_shutdown_acknowledged(&self) {
            self.session_stop.notify_one();
        }

        async fn dispatch_game(
            &self,
            call: Call,
            _include_steam: bool,
        ) -> Result<Outcome, ApiError> {
            self.scheduler
                .as_ref()
                .ok_or(ApiError::Unsupported)?
                .request(call)
                .await
        }

        async fn dispatch_overlay(&self, call: Call) -> Result<Outcome, ApiError> {
            self.overlay.request(call).await
        }

        async fn dispatch_discovery(
            &self,
            include_plugins: bool,
            extended: bool,
        ) -> Result<Outcome, ApiError> {
            let Outcome::DiscoveryReport(windows) = self
                .dispatch_game(Call::GameSchedulerDiscoverGames, false)
                .await?
            else {
                return Err(ApiError::Backend);
            };
            let plugins = if include_plugins || extended {
                let registry = self.discoveries.clone();
                let generation = registry.generation();
                let result = tokio::task::spawn_blocking(move || registry.scan(!extended))
                    .await
                    .map_err(|error| {
                        tracing::warn!(%error, "discovery worker stopped");
                        ApiError::Backend
                    })?;
                match result {
                    Ok(result) if generation == self.discoveries.generation() => result,
                    Ok(_) => Default::default(),
                    Err(error) => {
                        tracing::warn!(%error, "game discovery plugin store unavailable");
                        Default::default()
                    }
                }
            } else {
                Default::default()
            };
            let merged = legion_service::game_scheduler::detection::merge_discovery(
                *windows,
                plugins,
                Some(legion_protocol::MAX_FRAME),
            );
            if extended {
                Ok(Outcome::DiscoveryReport(Box::new(merged)))
            } else {
                Ok(Outcome::DiscoveredGames(
                    merged
                        .candidates
                        .into_iter()
                        .map(|item| item.game)
                        .collect(),
                ))
            }
        }

        async fn dispatch_plugin_registry(&self, call: Call) -> Result<Outcome, ApiError> {
            let mutates = !matches!(
                call,
                Call::PluginLocalStatus | Call::PluginGetDiscoverySettings { .. }
            );
            // Keep the registry write, runtime sync and GC ordered across IPC clients.
            let _mutation = if mutates {
                Some(self.registry_mutation.lock().await)
            } else {
                None
            };
            let registry = self.discoveries.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                let id = match call {
                    Call::PluginLocalStatus => {
                        return Ok(Outcome::LocalPlugins(Box::new(registry.local_status()?)));
                    }
                    Call::PluginAllowUnsigned { allow } => {
                        registry.allow_unsigned(allow)?;
                        return Ok(Outcome::LocalPlugins(Box::new(registry.local_status()?)));
                    }
                    Call::PluginImportUnsigned { directory } => {
                        registry.import_unsigned(&directory)?;
                        return Ok(Outcome::LocalPlugins(Box::new(registry.local_status()?)));
                    }
                    Call::PluginApproveUnsigned { id, fingerprint } => {
                        registry.approve_unsigned(&id, &fingerprint)?;
                        return Ok(Outcome::LocalPlugins(Box::new(registry.local_status()?)));
                    }
                    Call::PluginRevokeUnsigned { id } => {
                        registry.revoke_unsigned(&id, false)?;
                        return Ok(Outcome::LocalPlugins(Box::new(registry.local_status()?)));
                    }
                    Call::PluginRemoveUnsigned { id } => {
                        registry.revoke_unsigned(&id, true)?;
                        return Ok(Outcome::LocalPlugins(Box::new(registry.local_status()?)));
                    }
                    Call::PluginSetInstalledEnabled { id, enabled } => {
                        registry.set_installed_enabled(&id, enabled)?;
                        return Ok(Outcome::LocalPlugins(Box::new(registry.local_status()?)));
                    }
                    Call::PluginInstallLocal { id, version } => {
                        registry.register(&id, &version)?;
                        id
                    }
                    Call::PluginInstallBatch { items } => {
                        return Ok(Outcome::PluginBatchInstall(Box::new(
                            registry.register_batch(&items)?,
                        )));
                    }
                    Call::PluginRollback { id, version } => {
                        return Ok(Outcome::LocalPlugins(Box::new(
                            registry.rollback(&id, &version)?,
                        )));
                    }
                    Call::PluginUninstall { id } => {
                        registry.uninstall(&id)?;
                        id
                    }
                    Call::PluginGetDiscoverySettings { id } => id,
                    Call::PluginReplaceDiscoverySettings {
                        id,
                        revision,
                        settings,
                    } => {
                        registry.replace(&id, revision, *settings)?;
                        id
                    }
                    _ => return Err(DiscoveryError::Invalid),
                };
                Ok(Outcome::PluginDiscoverySettings(Box::new(
                    registry.settings(&id)?,
                )))
            })
            .await
            .map_err(|_| ApiError::Backend)?
            .map_err(|error| {
                tracing::warn!(%error, "plugin registry operation rejected");
                match error {
                    DiscoveryError::Invalid => ApiError::InvalidValue,
                    DiscoveryError::Changed => ApiError::PluginSettingsChanged,
                    DiscoveryError::FingerprintMismatch => ApiError::PluginFingerprintMismatch,
                    DiscoveryError::ApprovalDenied => ApiError::AccessDenied,
                    _ => ApiError::Backend,
                }
            })?;
            let batch = match &outcome {
                Outcome::PluginBatchInstall(result) => Some(&result.items),
                _ => None,
            };
            if mutates && batch.is_none_or(|items| items.iter().any(|item| item.ok)) {
                let healthy = sync_packaged_event_plugins(
                    &self.service,
                    &self.plugins,
                    &self.pipelines,
                    &self.discoveries,
                )
                .await;
                if let Some(items) = batch {
                    let ids: Vec<_> = items
                        .iter()
                        .filter(|item| item.ok && healthy.contains(&item.id))
                        .map(|item| item.id.clone())
                        .collect();
                    if !ids.is_empty() {
                        let registry = self.discoveries.clone();
                        match tokio::task::spawn_blocking(move || registry.prune_old_versions(&ids))
                            .await
                        {
                            Ok(Ok(_)) => {}
                            Ok(Err(error)) => {
                                tracing::warn!(%error, "old plugin version cleanup failed")
                            }
                            Err(error) => {
                                tracing::warn!(%error, "old plugin version cleanup worker stopped")
                            }
                        }
                    }
                }
            }
            Ok(outcome)
        }

        async fn dispatch(&self, call: Call) -> Result<Snapshot, ApiError> {
            let result = match call {
                Call::RefreshGpuOc => return Ok(self.service.refresh_gpu_oc().await),
                Call::GetState | Call::Subscribe | Call::SubscribePassive | Call::Shutdown => {
                    return Ok(self.service.snapshot());
                }
                Call::RefreshHostSettings => {
                    let host = self.host.lock().await;
                    return Ok(self.service.update_host_settings(host.snapshot().await));
                }
                Call::ManageConflictSuite { suite, disable } => {
                    let mut host = self.host.lock().await;
                    let result = host.manage(suite, disable).await;
                    self.service.refresh_controls().await;
                    let snapshot = self.service.update_host_settings(host.snapshot().await);
                    result.map(|()| snapshot)
                }
                Call::ManageLenovoStartup { pause } => {
                    let mut host = self.host.lock().await;
                    let result = host.manage_lenovo_startup(pause).await;
                    let snapshot = self.service.update_host_settings(host.snapshot().await);
                    result.map(|()| snapshot)
                }
                Call::SetAgentAutostart { enabled } => {
                    let mut host = self.host.lock().await;
                    let result = host.set_autostart(enabled).await;
                    let snapshot = self.service.update_host_settings(host.snapshot().await);
                    result.map(|()| snapshot)
                }
                Call::SetPerformance { mode } => {
                    let result = self.service.set_performance(mode).await;
                    if result.is_ok() {
                        let mut plugins = self.plugins.lock().await;
                        let samples = self.pipelines.lock().await.samples_temperature();
                        refresh_and_publish_plugins(&self.service, &mut plugins, samples).await;
                        return Ok(self.service.snapshot());
                    }
                    result
                }
                Call::SetBatteryConservation { enabled } => {
                    let result = self.service.set_battery_conservation(enabled).await;
                    if result.is_ok() {
                        let mut plugins = self.plugins.lock().await;
                        let samples = self.pipelines.lock().await.samples_temperature();
                        refresh_and_publish_plugins(&self.service, &mut plugins, samples).await;
                        return Ok(self.service.snapshot());
                    }
                    result
                }
                Call::Apply(action) => self.service.apply_advanced(action).await,
                Call::ApplyPowerPreset { limits } => self.service.apply_power_preset(limits).await,
                Call::SavePowerProfile { id, name, changes } => {
                    self.service.save_power_profile(id, name, changes).await
                }
                Call::SetLinkPowerPlans { enabled } => {
                    self.service.set_link_power_plans(enabled).await
                }
                Call::DeletePowerProfile { id } => self.service.delete_power_profile(id).await,
                Call::SetActivePowerProfile { id } => {
                    self.service.set_active_power_profile(id).await
                }
                Call::ReplaceAutomation { revision, rules } => {
                    let next = Pipelines::from_rules(rules).map_err(|error| {
                        tracing::warn!(%error, "invalid automation update");
                        ApiError::InvalidValue
                    })?;
                    let plugins = self.plugins.lock().await;
                    let mut pipelines = self.pipelines.lock().await;
                    if self
                        .service
                        .snapshot()
                        .extensions
                        .is_none_or(|current| current.automation_revision != revision)
                    {
                        return Err(ApiError::AutomationChanged);
                    }
                    let path = self.automation_path.clone();
                    let next = tokio::task::spawn_blocking(move || -> Result<Pipelines, String> {
                        interactive_user::as_user(|| next.save(&path))
                            .map_err(|error| error.to_string())?
                            .map_err(|error| error.to_string())?;
                        Ok(next)
                    })
                    .await
                    .map_err(|error| {
                        tracing::warn!(%error, "automation save worker failed");
                        ApiError::Backend
                    })?
                    .map_err(|error| {
                        tracing::warn!(%error, "could not persist automation rules");
                        ApiError::Backend
                    })?;
                    self.games.send_replace(next.games());
                    self.service.update_automation(next.rules());
                    publish_plugins(&self.service, &plugins, next.samples_temperature());
                    *pipelines = next;
                    return Ok(self.service.snapshot());
                }
                call @ (Call::ReloadPlugins | Call::SetPluginEnabled { .. }) => {
                    let _mutation = self.registry_mutation.lock().await;
                    let is_reload = matches!(call, Call::ReloadPlugins);
                    if is_reload {
                        audit_discovery(self.discoveries.clone()).await;
                    }
                    let mut plugins = self.plugins.lock().await;
                    let released = match call {
                        Call::SetPluginEnabled { id, enabled } => plugins.set_enabled(&id, enabled),
                        _ => plugins.reload(),
                    }
                    .map_err(plugin_error)?;
                    self.service.release_plugins(&released).await;
                    drop(plugins);
                    if is_reload {
                        sync_packaged_event_plugins(
                            &self.service,
                            &self.plugins,
                            &self.pipelines,
                            &self.discoveries,
                        )
                        .await;
                    } else {
                        let mut plugins = self.plugins.lock().await;
                        let samples = self.pipelines.lock().await.samples_temperature();
                        refresh_and_publish_plugins(&self.service, &mut plugins, samples).await;
                    }
                    return Ok(self.service.snapshot());
                }
                Call::PluginUiAction {
                    plugin_id,
                    view_id,
                    control_id,
                    value,
                } => {
                    if let legion_common::plugin_ui::UiActionValue::DirectoryAdd(ref path) = value {
                        let registry = self.discoveries.clone();
                        let pid = plugin_id.clone();
                        let dir = path.clone();
                        if let Ok(Err(error)) = tokio::task::spawn_blocking(move || {
                            registry.approve_user_directory(&pid, &dir)
                        })
                        .await
                        {
                            tracing::warn!(plugin = %plugin_id, %error, "failed to record user-picked directory grant");
                        }
                    }
                    let (result, dirty_storage) = {
                        let mut plugins = self.plugins.lock().await;
                        let result = plugins
                            .dispatch_ui_action(
                                &plugin_id,
                                &view_id,
                                &control_id,
                                &value,
                                &self.service.snapshot(),
                            )
                            .map_err(plugin_error)?;
                        let dirty = plugins.take_dirty_storage();
                        (result, dirty)
                    };
                    persist_dirty_storage(&self.discoveries, dirty_storage).await;
                    if !result.disabled.is_empty() {
                        self.service.release_plugins(&result.disabled).await;
                    }
                    let mut applied_any = false;
                    let mut first_error = None;
                    for (_plugin, action) in result.actions {
                        match self.service.apply(ControlOrigin::User, action).await {
                            Ok(_) => applied_any = true,
                            Err(error) => {
                                tracing::warn!(%error, "plugin UI action hardware write rejected");
                                if first_error.is_none() {
                                    first_error = Some(error);
                                }
                            }
                        }
                    }
                    let mut plugins = self.plugins.lock().await;
                    let samples = self.pipelines.lock().await.samples_temperature();
                    refresh_and_publish_plugins(&self.service, &mut plugins, samples).await;
                    if let Some(error) = first_error
                        && !applied_any
                    {
                        return Err(ApiError::from(&error));
                    }
                    return Ok(self.service.snapshot());
                }
                _ => return Err(ApiError::Unsupported),
            };
            result.map_err(|error| {
                tracing::warn!(%error, "hardware command rejected");
                ApiError::from(&error)
            })
        }
    }

    pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
        let options = Options::parse()?;
        if !options.background {
            // Scheduled starts are genuinely windowless; manual starts may reuse an existing console.
            unsafe {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
        tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "info".into()),
            )
            .init();
        // Options were parsed before attaching the optional console.
        let quirks = Quirks::load(options.quirks.as_deref())?;
        if options.validate_quirks {
            println!("Validated {} BIOS quirk rules.", quirks.count());
            return Ok(());
        }
        if options.probe {
            let mut hardware = WindowsHardware::detect(quirks, false).await?;
            hardware.refresh_gpu_oc(true).await;
            let mut snapshot = hardware.snapshot();
            if let Some(wmi) = hardware.thermal_monitor() {
                let sensors = wmi.thermal_readings().await;
                snapshot.telemetry.cpu_celsius = sensors.cpu_celsius;
                snapshot.telemetry.motherboard_celsius = sensors.motherboard_celsius;
                snapshot.telemetry.fan1_rpm = sensors.fan1_rpm;
                snapshot.telemetry.fan2_rpm = sensors.fan2_rpm;
            }
            println!("{}", serde_json::to_string_pretty(&snapshot)?);
            return Ok(());
        }
        let endpoint = Endpoint::current(options.mock)?;
        let Some(_instance) = endpoint.claim_agent()? else {
            tracing::info!("LegionAgent is already running in this logon session");
            return Ok(());
        };
        let server = Server::bind(endpoint)?;
        if options.mock {
            let mut hardware = MockHardware::default();
            let ac = matches!(options.mock_power.unwrap_or_default(), MockPower::Ac);
            hardware.set_cpu_conditions(ac, true);
            hardware.set_gpu_conditions(ac, false);
            serve(options, server, hardware).await
        } else {
            serve(
                options,
                server,
                WindowsHardware::detect(quirks, true).await?,
            )
            .await
        }
    }

    async fn serve(
        options: Options,
        server: Server,
        hardware: impl Hardware,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mock = options.mock;
        tracing::info!(mock, "starting legion agent");
        let service = Arc::new(LegionService::new(hardware));
        service
            .initialize_gpu_oc(options.mock_game_dir.clone())
            .await;
        service
            .initialize_power_profiles(options.mock_game_dir.clone())
            .await;
        service.set_agent_version(env!("CARGO_PKG_VERSION"));
        let automation_path = match options.automation {
            Some(ref path) => std::path::absolute(path)?,
            None => app_data::product_data()?.join(if mock {
                "automation.mock.toml"
            } else {
                "automation.toml"
            }),
        };
        let file = automation_path.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            interactive_user::as_user(|| Pipelines::load_or_default(&file))
        })
        .await?;
        let pipelines = match loaded {
            Ok(Ok(next)) => next,
            Ok(Err(error)) => {
                // A damaged rule file must not make the elevated hardware Agent unavailable.
                tracing::warn!(%error, "automation not loaded; keeping the saved file until the next explicit save");
                Pipelines::default()
            }
            Err(error) => {
                tracing::warn!(%error, "ordinary-user automation storage unavailable");
                Pipelines::default()
            }
        };
        let (games, watched_games) = watch::channel(pipelines.games());
        service.update_automation(pipelines.rules());
        let pipelines = Arc::new(Mutex::new(pipelines));
        let manager = Manager::new(options.plugins)?;
        let plugins = Arc::new(Mutex::new(manager));
        let events = service.events();
        let exe = std::env::current_exe()?;
        let mock_dir = options.mock_game_dir.map(std::path::absolute).transpose()?;
        let discoveries = Arc::new(Registry::new(mock, mock_dir.clone()));
        audit_discovery(discoveries.clone()).await;
        sync_packaged_event_plugins(&service, &plugins, &pipelines, &discoveries).await;
        let settings = match &mock_dir {
            Some(path) => InteractiveGameFiles::isolated_mock(path.clone()),
            None => InteractiveGameFiles::new(mock),
        };
        let (runtime, scheduler) = match GameRuntime::initialize(
            service.clone(),
            settings,
            Some(discoveries.clone()),
            mock,
            options.mock_power.unwrap_or_default(),
        )
        .await
        {
            Ok((runtime, handle)) => (Some(runtime), Some(handle)),
            Err(error) => {
                // A corrupt session journal is left intact; keep unrelated controls available.
                tracing::warn!(%error, "game scheduler unavailable; leaving its session journal unchanged");
                (None, None)
            }
        };
        let (shutdown, stopped) = oneshot::channel();
        let mut game_task = tokio::spawn(async move {
            match runtime {
                Some(runtime) => runtime.run(stopped).await,
                None => {
                    let _ = stopped.await;
                }
            }
        });
        let (overlay_runtime, overlay) =
            OverlayRuntime::initialize(service.clone(), OverlayFiles::new(mock, mock_dir), mock)
                .await;
        let (stop_overlay, overlay_stopped) = oneshot::channel();
        let overlay_task = tokio::spawn(overlay_runtime.run(overlay_stopped));
        let (tray_sender, tray_actions) = mpsc::channel(8);
        let session_stop = Arc::new(Notify::new());
        let tray = if mock {
            None
        } else {
            Tray::start(tray_sender, session_stop.clone())
                .inspect_err(|error| tracing::warn!(%error, "tray unavailable"))
                .ok()
        };
        let host = Host::new(exe.clone(), mock, tray.is_some());
        service.update_host_settings(host.snapshot().await);
        service.emit(Trigger::Startup.into());
        let mut task_finished = false;
        let result = tokio::select! {
            result = &mut game_task => {
                task_finished = true;
                result.map_err(std::io::Error::other)
            }
            result = server.run(Agent { service: service.clone(), plugins: plugins.clone(), pipelines: pipelines.clone(), games, automation_path, host: Mutex::new(host), scheduler: scheduler.clone(), overlay: overlay.clone(), session_stop: session_stop.clone(), discoveries: discoveries.clone(), registry_mutation: Mutex::new(()) }) => result,
            () = session_stop.notified() => Ok(()),
            () = service.monitor(mock) => Ok(()),
            () = service.listen() => Ok(()),
            () = handle_tray(&service, Desktop::next_to(&exe), tray_actions) => Ok(()),
            () = service.watch_games(watched_games) => Ok(()),
            () = service.expire_leases() => Ok(()),
            () = service.watch_gpu_oc() => Ok(()),
            () = sync_plugin_ui_on_state_change(&service, plugins.clone(), pipelines.clone()) => Ok(()),
            () = automate(&service, plugins, pipelines, discoveries, events) => Ok(()),
            result = tokio::signal::ctrl_c() => result,
        };
        let _ = stop_overlay.send(());
        let _ = shutdown.send(());
        if !task_finished {
            let _ = game_task.await;
        }
        let _ = overlay_task.await;
        drop(tray);
        Ok(result?)
    }

    async fn audit_discovery(registry: Arc<Registry>) {
        match tokio::task::spawn_blocking(move || registry.audit()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error, "discovery plugin audit failed"),
            Err(error) => tracing::warn!(%error, "discovery plugin audit worker stopped"),
        }
    }

    async fn persist_dirty_storage(
        registry: &Arc<Registry>,
        dirty: Vec<(String, legion_plugin::storage::PluginStorage)>,
    ) {
        if dirty.is_empty() {
            return;
        }
        let registry = registry.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for (id, storage) in dirty {
                if let Err(error) = registry.save_storage(&id, &storage) {
                    tracing::warn!(plugin = %id, %error, "failed to persist plugin storage");
                }
            }
        })
        .await;
    }

    async fn sync_packaged_event_plugins<H: Hardware>(
        service: &LegionService<H>,
        plugins: &Mutex<Manager>,
        pipelines: &Mutex<Pipelines>,
        registry: &Arc<Registry>,
    ) -> BTreeSet<String> {
        let registry = registry.clone();
        let (active, without_runtime) =
            match tokio::task::spawn_blocking(move || registry.verified_active_plugins()).await {
                Ok(Ok(active)) => active,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "packaged event plugin sync failed");
                    (Vec::new(), Vec::new())
                }
                Err(error) => {
                    tracing::warn!(%error, "packaged event plugin sync worker stopped");
                    (Vec::new(), Vec::new())
                }
            };
        let expected_runtime: BTreeSet<_> = active
            .iter()
            .map(|plugin| plugin.package.manifest.id.clone())
            .collect();
        let mut manager = plugins.lock().await;
        let released = manager.sync_external(active);
        if !released.is_empty() {
            service.release_plugins(&released).await;
        }
        let samples = pipelines.lock().await.samples_temperature();
        refresh_and_publish_plugins(service, &mut manager, samples).await;
        let development = manager.inventory().unwrap_or_default();
        without_runtime
            .into_iter()
            .chain(manager.enabled().into_iter().filter(|id| {
                expected_runtime.contains(id) && !development.iter().any(|entry| &entry.id == id)
            }))
            .collect()
    }

    async fn handle_tray<H: Hardware>(
        service: &LegionService<H>,
        desktop: Desktop,
        mut events: mpsc::Receiver<TrayAction>,
    ) {
        let desktop = Arc::new(std::sync::Mutex::new(desktop));
        while let Some(action) = events.recv().await {
            let result = match action {
                TrayAction::Exit => return,
                TrayAction::Open => {
                    let desktop = desktop.clone();
                    match tokio::task::spawn_blocking(move || {
                        desktop
                            .lock()
                            .map_err(|_| std::io::Error::other("desktop lock poisoned"))?
                            .open()
                    })
                    .await
                    {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => {
                            tracing::warn!(%error, "could not open the ordinary-user UI")
                        }
                        Err(error) => tracing::warn!(%error, "desktop launch worker failed"),
                    }
                    continue;
                }
                TrayAction::Mode(mode) => service.set_performance(mode).await,
            };
            if let Err(error) = result {
                tracing::warn!(%error, "tray command rejected");
            }
        }
        std::future::pending::<()>().await;
    }

    async fn sync_plugin_ui_on_state_change<H: Hardware>(
        service: &LegionService<H>,
        plugins: Arc<Mutex<Manager>>,
        pipelines: Arc<Mutex<Pipelines>>,
    ) {
        let mut receiver = service.control_state();
        while receiver.changed().await.is_ok() {
            let mut manager = plugins.lock().await;
            let samples = pipelines.lock().await.samples_temperature();
            refresh_and_publish_plugins(service, &mut manager, samples).await;
        }
    }

    async fn automate<H: Hardware>(
        service: &LegionService<H>,
        plugins: Arc<Mutex<Manager>>,
        pipelines: Arc<Mutex<Pipelines>>,
        discoveries: Arc<Registry>,
        mut events: broadcast::Receiver<AutomationEvent>,
    ) {
        loop {
            let event = match events.recv().await {
                Ok(event) => event,
                Err(broadcast::error::RecvError::Lagged(count)) => {
                    tracing::warn!(count, "automation events were skipped");
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => return,
            };
            let chains = pipelines.lock().await.actions(&event, &service.snapshot());
            for chain in chains {
                for action in chain {
                    if let Err(error) = service.apply(ControlOrigin::Pipeline, action).await {
                        tracing::debug!(%error, "pipeline action was rejected");
                        break;
                    }
                }
            }
            let (result, dirty_storage) = {
                let mut plugins = plugins.lock().await;
                let result = plugins.run(event.trigger, &service.snapshot());
                let dirty = plugins.take_dirty_storage();
                (result, dirty)
            };
            persist_dirty_storage(&discoveries, dirty_storage).await;
            if !result.disabled.is_empty() {
                service.release_plugins(&result.disabled).await;
            }
            for (plugin, action) in result.actions {
                if let Err(error) = service.apply(ControlOrigin::Plugin(plugin), action).await {
                    tracing::debug!(%error, "plugin action was rejected");
                }
            }
            let mut plugins = plugins.lock().await;
            let samples = pipelines.lock().await.samples_temperature();
            refresh_and_publish_plugins(service, &mut plugins, samples).await;
        }
    }

    async fn refresh_and_publish_plugins<H: Hardware>(
        service: &LegionService<H>,
        plugins: &mut Manager,
        temperature_pipelines: bool,
    ) {
        let disabled = plugins.refresh_ui(&service.snapshot());
        if !disabled.is_empty() {
            service.release_plugins(&disabled).await;
        }
        publish_plugins(service, plugins, temperature_pipelines);
    }

    fn publish_plugins<H: Hardware>(
        service: &LegionService<H>,
        plugins: &Manager,
        temperature_pipelines: bool,
    ) {
        service.update_plugins(
            plugins.enabled(),
            plugins.inventory(),
            plugins.log(),
            plugins.ui_contributions(),
        );
        service.set_background_sampling(temperature_pipelines || plugins.wants_temperature());
    }

    fn plugin_error(error: PluginError) -> ApiError {
        tracing::warn!(%error, "plugin update failed");
        match error {
            PluginError::InvalidManifest | PluginError::InvalidUiAction => ApiError::InvalidValue,
            PluginError::UnsupportedRuntime(_) => ApiError::Unsupported,
            _ => ApiError::Backend,
        }
    }

    #[derive(Default)]
    struct Options {
        mock: bool,
        background: bool,
        probe: bool,
        automation: Option<PathBuf>,
        mock_game_dir: Option<PathBuf>,
        mock_power: Option<MockPower>,
        plugins: Option<PathBuf>,
        quirks: Option<PathBuf>,
        validate_quirks: bool,
    }

    impl Options {
        fn parse() -> Result<Self, Box<dyn std::error::Error>> {
            const USAGE: &str = "usage: LegionAgent [--mock | --background] [--automation FILE] [--plugins DIR] [--mock-game-dir DIR] [--mock-power ac|battery|unknown] [--quirks FILE] | --probe [--quirks FILE] | --validate-quirks FILE";
            let mut options = Self::default();
            let mut args = std::env::args_os().skip(1);
            while let Some(flag) = args.next() {
                match flag.to_str() {
                    Some("--mock") if !options.mock => options.mock = true,
                    Some("--background") if !options.background => options.background = true,
                    Some("--probe") if !options.probe => options.probe = true,
                    Some("--automation") if options.automation.is_none() => {
                        options.automation = Some(args.next().ok_or(USAGE)?.into());
                    }
                    Some("--mock-game-dir") if options.mock_game_dir.is_none() => {
                        options.mock_game_dir = Some(args.next().ok_or(USAGE)?.into());
                    }
                    Some("--mock-power") if options.mock_power.is_none() => {
                        options.mock_power = Some(
                            match args.next().as_deref().and_then(|value| value.to_str()) {
                                Some("ac") => MockPower::Ac,
                                Some("battery") => MockPower::Battery,
                                Some("unknown") => MockPower::Unknown,
                                _ => return Err(USAGE.into()),
                            },
                        );
                    }
                    Some("--plugins") if options.plugins.is_none() => {
                        options.plugins = Some(args.next().ok_or(USAGE)?.into());
                    }
                    Some("--quirks") if options.quirks.is_none() => {
                        options.quirks = Some(args.next().ok_or(USAGE)?.into());
                    }
                    Some("--validate-quirks") if options.quirks.is_none() => {
                        options.quirks = Some(args.next().ok_or(USAGE)?.into());
                        options.validate_quirks = true;
                    }
                    _ => return Err(USAGE.into()),
                }
            }
            if options.probe
                && (options.mock
                    || options.background
                    || options.automation.is_some()
                    || options.plugins.is_some())
            {
                return Err(USAGE.into());
            }
            if ((options.mock_game_dir.is_some() || options.mock_power.is_some()) && !options.mock)
                || (options.mock && options.background)
                || options.validate_quirks
                    && (options.probe
                        || options.background
                        || options.mock
                        || options.automation.is_some()
                        || options.plugins.is_some())
            {
                return Err(USAGE.into());
            }
            Ok(options)
        }
    }
}

#[cfg(windows)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    windows::run().await
}

#[cfg(not(windows))]
fn main() {
    eprintln!("LegionAgent requires Windows.");
    std::process::exit(1);
}
