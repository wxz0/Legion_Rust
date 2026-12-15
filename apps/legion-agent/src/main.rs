#[cfg(windows)]
mod windows {
    use std::{path::PathBuf, sync::Arc};

    use legion_common::{Snapshot, Trigger};
    use legion_device::{Quirks, WindowsHardware};
    use legion_hal::{Hardware, MockHardware};
    use legion_ipc::{Endpoint, Handler, Server};
    use legion_plugin::{Manager, PluginError};
    use legion_protocol::{ApiError, Call};
    use legion_service::{AutomationEvent, ControlOrigin, LegionService, Pipelines};
    use tokio::sync::{Mutex, broadcast, watch};

    struct Agent<H> {
        service: Arc<LegionService<H>>,
        plugins: Arc<Mutex<Manager>>,
        pipelines: Arc<Mutex<Pipelines>>,
        games: watch::Sender<Vec<String>>,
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
        tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "info".into()),
            )
            .init();
        let options = Options::parse()?;
        let quirks = Quirks::load(options.quirks.as_deref())?;
        if options.validate_quirks {
            println!("Validated {} BIOS quirk rules.", quirks.count());
            return Ok(());
        }
        if options.probe {
            let hardware = WindowsHardware::detect(quirks, false).await?;
            println!("{}", serde_json::to_string_pretty(&hardware.snapshot())?);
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
        let pipelines = options
            .automation
            .as_deref()
            .map(Pipelines::load)
            .transpose()?
            .unwrap_or_default();
        let samples = pipelines.samples_temperature();
        let (games, watched_games) = watch::channel(pipelines.games());
        service.update_automation(pipelines.rules());
        let pipelines = Arc::new(Mutex::new(pipelines));
        let manager = Manager::new(options.plugins)?;
        publish_plugins(&service, &manager, samples);
        let plugins = Arc::new(Mutex::new(manager));
        let events = service.events();
        let server = Server::bind(Endpoint::current(mock)?)?;
        service.emit(Trigger::Startup.into());
        tokio::select! {
            result = server.run(Agent { service: service.clone(), plugins: plugins.clone(), pipelines: pipelines.clone(), games }) => result?,
            () = service.monitor(mock) => {},
            () = service.listen() => {},
            () = service.watch_games(watched_games) => {},
            () = service.expire_leases() => {},
            () = automate(&service, plugins, pipelines, events) => {},
            result = tokio::signal::ctrl_c() => result?,
        }
        Ok(())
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
        probe: bool,
        automation: Option<PathBuf>,
        plugins: Option<PathBuf>,
        quirks: Option<PathBuf>,
        validate_quirks: bool,
    }

    impl Options {
        fn parse() -> Result<Self, Box<dyn std::error::Error>> {
            const USAGE: &str = "usage: LegionAgent [--mock] [--automation FILE] [--plugins DIR] [--quirks FILE] | --probe [--quirks FILE] | --validate-quirks FILE";
            let mut options = Self::default();
            let mut args = std::env::args_os().skip(1);
            while let Some(flag) = args.next() {
                match flag.to_str() {
                    Some("--mock") if !options.mock => options.mock = true,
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
                && (options.mock || options.automation.is_some() || options.plugins.is_some())
            {
                return Err(USAGE.into());
            }
            if options.validate_quirks
                && (options.probe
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
