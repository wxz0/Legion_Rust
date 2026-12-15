#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod host;
#[cfg(windows)]
mod tray;

#[cfg(windows)]
mod windows {
    use std::{path::PathBuf, sync::Arc};
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

    use crate::{
        host::Host,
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
    use legion_protocol::{ApiError, Call};
    use legion_service::{AutomationEvent, ControlOrigin, LegionService, Pipelines};
    use tokio::sync::{Mutex, broadcast, mpsc, watch};

    struct Agent<H> {
        service: Arc<LegionService<H>>,
        plugins: Arc<Mutex<Manager>>,
        pipelines: Arc<Mutex<Pipelines>>,
        games: watch::Sender<Vec<String>>,
        automation_path: PathBuf,
        host: Mutex<Host>,
    }

    impl<H: Hardware> Handler for Agent<H> {
        fn subscribe(&self, poll_gpu: bool) -> (watch::Receiver<Snapshot>, impl Send) {
            self.service.subscribe(poll_gpu)
        }

        async fn dispatch(&self, call: Call) -> Result<Snapshot, ApiError> {
            let result = match call {
                Call::GetState | Call::Subscribe | Call::SubscribePassive => {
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
                Call::SetPerformance { mode } => self.service.set_performance(mode).await,
                Call::SetBatteryConservation { enabled } => {
                    self.service.set_battery_conservation(enabled).await
                }
                Call::Apply(action) => self.service.apply_advanced(action).await,
                Call::ApplyPowerPreset { limits } => self.service.apply_power_preset(limits).await,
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
                    let mut plugins = self.plugins.lock().await;
                    let released = match call {
                        Call::SetPluginEnabled { id, enabled } => plugins.set_enabled(&id, enabled),
                        _ => plugins.reload(),
                    }
                    .map_err(plugin_error)?;
                    self.service.release_plugins(&released).await;
                    publish_plugins(
                        &self.service,
                        &plugins,
                        self.pipelines.lock().await.samples_temperature(),
                    );
                    return Ok(self.service.snapshot());
                }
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
            let hardware = WindowsHardware::detect(quirks, false).await?;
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
        if options.mock {
            serve(options, MockHardware::default()).await
        } else {
            serve(options, WindowsHardware::detect(quirks, true).await?).await
        }
    }

    async fn serve(
        options: Options,
        hardware: impl Hardware,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mock = options.mock;
        tracing::info!(mock, "starting legion agent");
        let service = Arc::new(LegionService::new(hardware));
        let server = Server::bind(Endpoint::current(mock)?)?;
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
        let samples = pipelines.samples_temperature();
        let (games, watched_games) = watch::channel(pipelines.games());
        service.update_automation(pipelines.rules());
        let pipelines = Arc::new(Mutex::new(pipelines));
        let manager = Manager::new(options.plugins)?;
        publish_plugins(&service, &manager, samples);
        let plugins = Arc::new(Mutex::new(manager));
        let events = service.events();
        let exe = std::env::current_exe()?;
        let (tray_sender, tray_actions) = mpsc::channel(8);
        let tray = if mock {
            None
        } else {
            Tray::start(tray_sender, None)
                .inspect_err(|error| tracing::warn!(%error, "tray unavailable"))
                .ok()
        };
        let host = Host::new(exe.clone(), mock, tray.is_some());
        service.update_host_settings(host.snapshot().await);
        service.emit(Trigger::Startup.into());
        tokio::select! {
            result = server.run(Agent { service: service.clone(), plugins: plugins.clone(), pipelines: pipelines.clone(), games, automation_path, host: Mutex::new(host) }) => result?,
            () = service.monitor(mock) => {},
            () = service.listen() => {},
            () = handle_tray(&service, Desktop::next_to(&exe), tray_actions) => {},
            () = service.watch_games(watched_games) => {},
            () = service.expire_leases() => {},
            () = automate(&service, plugins, pipelines, events) => {},
            result = tokio::signal::ctrl_c() => result?,
        }
        Ok(())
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
                // The menu is disabled until WP-G4 supplies a live scheduler status source.
                TrayAction::ToggleGameSchedulerPause => Err(legion_common::HalError::Unsupported),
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
                TrayAction::ToggleConservation => match service.snapshot().battery_conservation {
                    Some(enabled) => service.set_battery_conservation(!enabled).await,
                    None => Err(legion_common::HalError::Unsupported),
                },
            };
            if let Err(error) = result {
                tracing::warn!(%error, "tray command rejected");
            }
        }
        std::future::pending::<()>().await;
    }

    async fn automate<H: Hardware>(
        service: &LegionService<H>,
        plugins: Arc<Mutex<Manager>>,
        pipelines: Arc<Mutex<Pipelines>>,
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
            let mut plugins = plugins.lock().await;
            let result = plugins.run(event.trigger, &service.snapshot());
            if !result.disabled.is_empty() {
                service.release_plugins(&result.disabled).await;
            }
            publish_plugins(
                service,
                &plugins,
                pipelines.lock().await.samples_temperature(),
            );
            for (plugin, action) in result.actions {
                if let Err(error) = service.apply(ControlOrigin::Plugin(plugin), action).await {
                    tracing::debug!(%error, "plugin action was rejected");
                }
            }
        }
    }

    fn publish_plugins<H: Hardware>(
        service: &LegionService<H>,
        plugins: &Manager,
        temperature_pipelines: bool,
    ) {
        service.update_plugins(plugins.enabled(), plugins.inventory(), plugins.log());
        service.set_background_sampling(temperature_pipelines || plugins.wants_temperature());
    }

    fn plugin_error(error: PluginError) -> ApiError {
        tracing::warn!(%error, "plugin update failed");
        ApiError::Backend
    }

    #[derive(Default)]
    struct Options {
        mock: bool,
        background: bool,
        probe: bool,
        automation: Option<PathBuf>,
        plugins: Option<PathBuf>,
        quirks: Option<PathBuf>,
        validate_quirks: bool,
    }

    impl Options {
        fn parse() -> Result<Self, Box<dyn std::error::Error>> {
            const USAGE: &str = "usage: LegionAgent [--mock | --background] [--automation FILE] [--plugins DIR] [--quirks FILE] | --probe [--quirks FILE] | --validate-quirks FILE";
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
            if (options.mock && options.background)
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
