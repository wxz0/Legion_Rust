//! Agent-side serialization for scheduler ticks, hardware events and IPC mutations.
use std::{
    collections::BTreeSet,
    future::pending,
    io,
    sync::{Arc, Mutex},
    time::Duration,
};

mod notices;

use self::notices::Notices;
use legion_agent::popup::PopupHost;
use legion_common::{
    Trigger,
    game_scheduler::{
        DiscoveredGame, GameSchedulerConfig, GameSchedulerPhase, GameSource, MemoryCleanupMode,
    },
    plugin_discovery::ScanResult,
};
use legion_hal::{
    Hardware,
    backends::{game_store::GameStoreCache, power},
};
use legion_protocol::{
    ApiError, Call, MAX_GAME_CONFIG_BYTES, Outcome, game_library::merge_discovered_games,
};
use legion_service::{
    AutomationEvent, LegionService,
    game_scheduler::{
        Clock, GameScheduler, InteractiveGameFiles, ManualOverrideEvent, PeripheralLock,
        PowerProvider,
        detection::{self, Detection, GpuGameIdentity},
    },
    plugin_discovery::{Registry, classify_cached_windows_games, classify_windows_games},
};
use tokio::{
    sync::{broadcast, mpsc, oneshot},
    task::JoinSet,
    time::{Instant, sleep_until},
};

const LIBRARY_SCAN_INTERVAL: Duration = Duration::from_secs(120);
const PLUGIN_SCAN_INTERVAL: Duration = Duration::from_secs(180);
const POST_GAME_SCAN_DELAY: Duration = Duration::from_secs(30);
const ACTIVE_GPU_PROCESS_PROBE_INTERVAL: Duration = Duration::from_secs(10);

struct DiscoverySchedule {
    library: Instant,
    plugins: Instant,
    resume_after: Instant,
    plugin_generation: Option<u64>,
}

struct PeriodicScan {
    epoch: u64,
    registry_generation: Option<u64>,
    windows: Option<io::Result<ScanResult>>,
    plugins: Option<ScanResult>,
}

impl DiscoverySchedule {
    fn new(now: Instant) -> Self {
        Self {
            library: now,
            plugins: now,
            resume_after: now,
            plugin_generation: None,
        }
    }

    fn deadline(&self, now: Instant, generation: Option<u64>) -> Instant {
        let next_plugin = generation.map(|generation| {
            if self.plugin_generation == Some(generation) {
                self.plugins
            } else {
                now
            }
        });
        next_plugin
            .map_or(self.library, |plugins| self.library.min(plugins))
            .max(self.resume_after)
    }

    fn take_due(&mut self, now: Instant, generation: Option<u64>) -> (bool, Option<u64>) {
        if now < self.resume_after {
            return (false, None);
        }
        let library_due = now >= self.library;
        if library_due {
            self.library = now + LIBRARY_SCAN_INTERVAL;
        }
        let plugins_due = generation.filter(|&generation| {
            now >= self.plugins || self.plugin_generation != Some(generation)
        });
        if plugins_due.is_some() {
            self.plugins = now + PLUGIN_SCAN_INTERVAL;
            self.plugin_generation = plugins_due;
        }
        (library_due, plugins_due)
    }
}

#[derive(Clone)]
pub(super) struct SchedulerHandle(mpsc::Sender<Command>);

impl SchedulerHandle {
    pub(super) async fn request(&self, call: Call) -> Result<Outcome, ApiError> {
        let (reply, response) = oneshot::channel();
        self.0
            .send(Command { call, reply })
            .await
            .map_err(|_| ApiError::Backend)?;
        response.await.map_err(|_| ApiError::Backend)?
    }
}

struct Command {
    call: Call,
    reply: oneshot::Sender<Result<Outcome, ApiError>>,
}

pub(super) struct Runtime<H> {
    service: Arc<LegionService<H>>,
    settings: InteractiveGameFiles,
    discoveries: Option<Arc<Registry>>,
    scheduler: GameScheduler<InteractiveGameFiles>,
    game_store: Arc<Mutex<GameStoreCache>>,
    windows_discovery: ScanResult,
    plugin_discovery: Option<(u64, ScanResult)>,
    catalog: Arc<[DiscoveredGame]>,
    popup: Notices,
    mock: bool,
    power: AgentPower,
    commands: mpsc::Receiver<Command>,
    events: broadcast::Receiver<AutomationEvent>,
    overrides: broadcast::Receiver<ManualOverrideEvent>,
    next_poll: Option<Instant>,
    discovery_schedule: DiscoverySchedule,
    library_writes_allowed: bool,
    power_epoch: u64,
    detection_failed: bool,
    last_phase: Option<GameSchedulerPhase>,
    cached_gpu_games: Vec<GpuGameIdentity>,
    next_gpu_process_probe: Instant,
}

impl<H: Hardware> Runtime<H> {
    pub(super) async fn initialize(
        service: Arc<LegionService<H>>,
        settings: InteractiveGameFiles,
        discoveries: Option<Arc<Registry>>,
        mock: bool,
        mock_power: MockPower,
    ) -> io::Result<(Self, SchedulerHandle)> {
        let files = settings.clone();
        let (scheduler, library_writes_allowed) = tokio::task::spawn_blocking(move || {
            let (config, valid) = match files.load_config() {
                Ok(config) if config_fits_ipc(&config) => (config, true),
                result => {
                    let reason = match result {
                        Ok(_) => "config exceeds the IPC limit",
                        Err(legion_service::game_scheduler::ConfigError::Parse(_)) => "invalid TOML",
                        Err(legion_service::game_scheduler::ConfigError::Invalid(reason)) => reason,
                        Err(_) => "config could not be read",
                    };
                    tracing::warn!(reason, "game scheduler config unavailable; using defaults without overwriting the file");
                    (GameSchedulerConfig::default(), false)
                }
            };
            GameScheduler::new(config, files).map(|scheduler| (scheduler, valid))
        }).await.map_err(io::Error::other)?.map_err(io::Error::other)?;
        // Keep mock automation silent; the explicit preview RPC still exercises its payload.
        let popup = if mock {
            None
        } else {
            tokio::task::spawn_blocking(PopupHost::start)
                .await
                .map_err(io::Error::other)
                .and_then(|result| result)
                .inspect_err(|error| tracing::warn!(%error, "game scheduler popup unavailable"))
                .ok()
        };
        let (sender, commands) = mpsc::channel(8);
        let mut runtime = Self {
            events: service.events(),
            overrides: service.game_manual_overrides(),
            service,
            settings,
            discoveries,
            scheduler,
            game_store: Arc::new(Mutex::new(GameStoreCache::default())),
            windows_discovery: ScanResult::default(),
            plugin_discovery: None,
            catalog: Arc::default(),
            popup: Notices::new(popup, mock),
            mock,
            power: if mock {
                AgentPower::Mock(mock_power)
            } else {
                AgentPower::Real
            },
            commands,
            next_poll: Some(Instant::now()),
            discovery_schedule: DiscoverySchedule::new(Instant::now()),
            library_writes_allowed,
            power_epoch: 0,
            detection_failed: false,
            last_phase: None,
            cached_gpu_games: Vec::new(),
            next_gpu_process_probe: Instant::now(),
        };
        runtime.publish();
        Ok((runtime, SchedulerHandle(sender)))
    }

    pub(super) async fn run(mut self, mut shutdown: oneshot::Receiver<()>) {
        let mut scans = JoinSet::new();
        loop {
            let deadline = if self.scheduler.is_suspended() {
                None
            } else if self.detection_failed {
                self.next_poll
            } else {
                self.next_poll
                    .into_iter()
                    .chain(self.scheduler.next_wakeup(&RealClock))
                    .min()
            };
            let scan_deadline = self.discovery_schedule.deadline(
                Instant::now(),
                self.discoveries
                    .as_ref()
                    .map(|registry| registry.generation()),
            );
            tokio::select! {
                _ = &mut shutdown => break,
                event = self.events.recv() => self.hardware_event(event),
                event = self.overrides.recv() => {
                    self.manual_override(event);
                    self.publish();
                }
                command = self.commands.recv() => {
                    let Some(command) = command else { break; };
                    if !command.reply.is_closed() {
                        let result = self.handle(command.call).await;
                        let _ = command.reply.send(result);
                    }
                }
                () = async {
                    match deadline { Some(deadline) => sleep_until(deadline).await, None => pending().await }
                } => self.tick().await,
                () = async {
                    match &self.discoveries {
                        Some(registry) => registry.wait_for_discovery_change().await,
                        None => pending().await,
                    }
                }, if self.periodic_library_scan_allowed() => {},
                () = sleep_until(scan_deadline), if self.periodic_library_scan_allowed() && scans.is_empty() => {
                    self.drain_events();
                    if self.periodic_library_scan_allowed() {
                        let registry = self.discoveries.as_ref();
                        let registry_generation = registry.map(|registry| registry.generation());
                        let (library_due, plugin_generation) = self.discovery_schedule.take_due(
                            Instant::now(), registry_generation
                        );
                        let plugin_scan = registry.cloned().zip(plugin_generation);
                        if !library_due && plugin_scan.is_none() {
                            continue;
                        }
                        let store = self.game_store.clone();
                        let mock = self.mock;
                        let epoch = self.power_epoch;
                        scans.spawn_blocking(move || {
                            let windows = library_due.then(|| discover_library(mock, &store, true));
                            let plugins = match plugin_scan {
                                Some((registry, generation)) => match registry.scan(false) {
                                    Ok(result) if registry.generation() == generation => Some(result),
                                    Ok(_) => None,
                                    Err(error) => {
                                        tracing::debug!(%error, "background discovery plugin scan unavailable");
                                        None
                                    }
                                },
                                None => None,
                            };
                            PeriodicScan { epoch, registry_generation, windows, plugins }
                        });
                    }
                }
                Some(result) = scans.join_next(), if !scans.is_empty() => {
                    self.drain_events();
                    match result {
                        Ok(scan) => self.apply_periodic_scan(scan).await,
                        Err(error) => tracing::warn!(%error, "Windows game discovery worker stopped"),
                    }
                }
            }
        }
    }

    fn monitors_library(&self) -> bool {
        self.library_writes_allowed
            && !self.scheduler.is_suspended()
            && self.scheduler.config().detection.use_game_config_store
    }

    fn periodic_library_scan_allowed(&self) -> bool {
        self.monitors_library()
            && !matches!(
                self.scheduler.status().phase,
                GameSchedulerPhase::Active | GameSchedulerPhase::RestorePending { .. }
            )
    }

    async fn apply_periodic_scan(&mut self, scan: PeriodicScan) {
        if scan.epoch != self.power_epoch
            || !self.periodic_library_scan_allowed()
            || Instant::now() < self.discovery_schedule.resume_after
        {
            return;
        }
        let windows_updated = match scan.windows {
            Some(Ok(report)) => {
                self.windows_discovery = report;
                true
            }
            Some(Err(error)) => {
                tracing::debug!(%error, "Windows game catalog unavailable");
                false
            }
            None => false,
        };

        let generation = self
            .discoveries
            .as_ref()
            .map(|registry| registry.generation());
        if self
            .plugin_discovery
            .as_ref()
            .is_some_and(|(cached, _)| Some(*cached) != generation)
        {
            self.plugin_discovery = None;
        }
        if generation != scan.registry_generation
            || generation.is_some_and(|value| !value.is_multiple_of(2))
        {
            // Keep the Windows snapshot for the next scan with current plugin permissions.
            return;
        }
        let plugins_updated = if let (Some(generation), Some(report)) = (generation, scan.plugins) {
            self.plugin_discovery = Some((generation, report));
            true
        } else {
            false
        };

        if !windows_updated && !plugins_updated {
            return;
        }
        // Each source is refreshed on its own schedule. Merge the latest eligible snapshots.
        let plugins = self
            .plugin_discovery
            .as_ref()
            .map(|(_, report)| report.clone())
            .unwrap_or_default();
        let combined = detection::merge_discovery(self.windows_discovery.clone(), plugins, None);
        self.catalog = combined
            .candidates
            .iter()
            .filter(|item| {
                item.game.source == GameSource::GameConfigStore
                    || item
                        .additional_sources
                        .contains(&GameSource::GameConfigStore)
            })
            .map(|item| item.game.clone())
            .collect();
        let games: Vec<_> = combined
            .candidates
            .into_iter()
            .map(|item| item.game)
            .collect();
        if !games.is_empty()
            && let Err(error) = self.save_discovered_games(&games).await
        {
            tracing::warn!(%error, "could not save newly discovered games");
        }
    }

    async fn save_discovered_games(&mut self, games: &[DiscoveredGame]) -> Result<(), ApiError> {
        if !self.monitors_library() {
            return Ok(());
        }
        let current = self.scheduler.config();
        if current.profiles.len() >= legion_common::game_scheduler::MAX_GAME_PROFILES {
            return Ok(());
        }
        let new_games = games.iter().filter(|game| {
            !current.profiles.iter().any(|profile| {
                profile
                    .match_target
                    .matches(&game.executable, game.full_path.as_deref())
            })
        });
        let mut config = current.clone();
        let count = config.profiles.len();
        merge_discovered_games(&mut config, &[], new_games);
        if config.profiles.len() > count {
            let added = config.profiles.len() - count;
            self.persist_config(config).await?;
            self.publish();
            tracing::info!(added, "added newly recognized Windows games to the library");
        }
        Ok(())
    }

    async fn persist_config(&mut self, config: GameSchedulerConfig) -> Result<(), ApiError> {
        // Save before publishing a new revision, even if the requesting client disconnects.
        let files = self.settings.clone();
        let config = tokio::task::spawn_blocking(move || {
            files.save_config(&config)?;
            Ok::<_, legion_service::game_scheduler::ConfigError>(config)
        })
        .await
        .map_err(backend)?
        .map_err(backend)?;
        self.scheduler.replace_config(config).map_err(backend)
    }

    fn hardware_event(&mut self, event: Result<AutomationEvent, broadcast::error::RecvError>) {
        match event.map(|event| event.trigger) {
            Ok(Trigger::Suspend) => {
                self.power_epoch = self.power_epoch.wrapping_add(1);
                self.scheduler.suspend();
            }
            Ok(Trigger::Resume) => {
                self.power_epoch = self.power_epoch.wrapping_add(1);
                self.scheduler.wake();
                self.next_poll = Some(Instant::now());
                self.next_gpu_process_probe = Instant::now();
                self.discovery_schedule.library = Instant::now();
                self.discovery_schedule.plugins = Instant::now();
            }
            Ok(Trigger::OnAc | Trigger::OnBattery)
            | Err(broadcast::error::RecvError::Lagged(_)) => {
                self.next_poll = Some(Instant::now());
                self.next_gpu_process_probe = Instant::now();
            }
            _ => {}
        }
    }

    fn manual_override(&mut self, event: Result<ManualOverrideEvent, broadcast::error::RecvError>) {
        let mut apply = |value| {
            if let Err(error) = self.scheduler.manual_override(value) {
                tracing::warn!(%error, "could not persist manual override");
            }
        };
        match event {
            Ok(value) => apply(value),
            // Conservative when the event queue overflows: give the user ownership of every lock.
            Err(broadcast::error::RecvError::Lagged(_)) => {
                apply(ManualOverrideEvent::ThermalMode);
                for lock in [
                    PeripheralLock::Fn,
                    PeripheralLock::Touchpad,
                    PeripheralLock::WinKey,
                ] {
                    apply(ManualOverrideEvent::PeripheralLock(lock));
                }
            }
            Err(broadcast::error::RecvError::Closed) => {}
        }
    }

    fn drain_events(&mut self) {
        use broadcast::error::TryRecvError;
        loop {
            match self.events.try_recv() {
                Ok(event) => self.hardware_event(Ok(event)),
                Err(TryRecvError::Lagged(n)) => {
                    self.hardware_event(Err(broadcast::error::RecvError::Lagged(n)))
                }
                _ => break,
            }
        }
        loop {
            match self.overrides.try_recv() {
                Ok(event) => self.manual_override(Ok(event)),
                Err(TryRecvError::Lagged(n)) => {
                    self.manual_override(Err(broadcast::error::RecvError::Lagged(n)))
                }
                _ => break,
            }
        }
    }

    async fn detect(&mut self, force_gpu_probe: bool) -> io::Result<Detection> {
        let mut config = self.scheduler.config().clone();
        if !config.enabled {
            self.cached_gpu_games.clear();
            return Ok(Detection::default());
        }
        if self.mock {
            // Mock may match explicitly configured test processes, but never loads NVAPI or HKCU game sources.
            config.detection.use_game_config_store = false;
            config.detection.use_discrete_gpu_processes = false;
        }
        let now = Instant::now();
        let reuse_gpu_games = !force_gpu_probe
            && config.detection.use_discrete_gpu_processes
            && self.scheduler.status().phase == GameSchedulerPhase::Active
            && now < self.next_gpu_process_probe;
        let cached = reuse_gpu_games.then(|| self.cached_gpu_games.clone());
        let catalog = self.catalog.clone();
        let detection = tokio::task::spawn_blocking(move || {
            detection::poll_with_gpu_cache(&config, &catalog, cached.as_deref())
        })
        .await
        .map_err(io::Error::other)??;
        self.cached_gpu_games.clone_from(&detection.gpu_games);
        if detection.gpu_probed {
            self.next_gpu_process_probe = Instant::now() + ACTIVE_GPU_PROCESS_PROBE_INTERVAL;
        }
        Ok(detection)
    }

    async fn tick(&mut self) {
        self.drain_events();
        if self.scheduler.is_suspended() {
            return;
        }
        let epoch = self.power_epoch;
        let result = self.detect(false).await;
        self.drain_events();
        if self.scheduler.is_suspended() || self.power_epoch != epoch {
            // An observation taken before suspend is not authoritative after waking.
            return;
        }
        let interval = Duration::from_millis(u64::from(
            self.scheduler.config().detection.poll_interval_ms,
        ));
        self.next_poll = self
            .scheduler
            .config()
            .enabled
            .then(|| Instant::now() + interval);
        self.detection_failed = false;
        match result {
            Ok(detection) => {
                if let Err(error) = self
                    .scheduler
                    .reconcile(
                        &detection.games,
                        detection.foreground_pid,
                        &RealClock,
                        &self.power,
                        &*self.service,
                        &self.popup,
                    )
                    .await
                {
                    // In particular, do not spin on an overdue deadline when journal I/O fails.
                    self.detection_failed = true;
                    tracing::warn!(%error, "game scheduler reconciliation deferred");
                }
            }
            Err(error) => {
                self.detection_failed = true;
                // An unavailable snapshot is not evidence that every game exited.
                tracing::debug!(%error, "game detection unavailable; preserving the current session");
            }
        }
        if self.detection_failed {
            self.next_poll = Some(Instant::now() + interval);
        }
        self.publish();
    }

    fn publish(&mut self) {
        let mut status = self.scheduler.status().clone();
        let previous = self.last_phase.replace(status.phase);
        if previous.map(|phase| std::mem::discriminant(&phase))
            != Some(std::mem::discriminant(&status.phase))
        {
            tracing::info!(?previous, phase = ?status.phase, active_games = status.active_games.len(), "game scheduler phase changed");
            if matches!(
                previous,
                Some(GameSchedulerPhase::Active | GameSchedulerPhase::RestorePending { .. })
            ) && status.phase == GameSchedulerPhase::Idle
            {
                self.discovery_schedule.resume_after = Instant::now() + POST_GAME_SCAN_DELAY;
            }
        }
        // The full process set remains available to arbitration and memory protection.
        status.active_games.truncate(24);
        self.service.update_game_scheduler_status(status);
    }

    async fn handle(&mut self, call: Call) -> Result<Outcome, ApiError> {
        self.drain_events();
        match call {
            Call::GameSchedulerGetConfig => {
                return Ok(Outcome::GameSchedulerConfig(Box::new(
                    self.scheduler.config().clone(),
                )));
            }
            Call::GameSchedulerReplaceConfig { revision, config } => {
                if self.scheduler.status().config_revision != revision {
                    return Err(ApiError::AutomationChanged);
                }
                if config.validate().is_err() || !config_fits_ipc(&config) {
                    return Err(ApiError::InvalidValue);
                }
                let was_monitoring = self.monitors_library();
                self.persist_config(*config).await?;
                self.next_gpu_process_probe = Instant::now();
                self.library_writes_allowed = true;
                if !was_monitoring && self.monitors_library() {
                    self.discovery_schedule.library = Instant::now();
                    self.discovery_schedule.plugins = Instant::now();
                }
                self.tick().await;
            }
            Call::GameSchedulerSetPaused { paused } => self.pause(paused).await?,
            Call::GameSchedulerDiscoverGames => {
                let store = self.game_store.clone();
                let mock = self.mock;
                let scan =
                    tokio::task::spawn_blocking(move || discover_library(mock, &store, false))
                        .await
                        .map_err(backend)?
                        .map_err(backend)?;
                return Ok(Outcome::DiscoveryReport(Box::new(scan)));
            }
            Call::GameSchedulerTestPopup => self.popup.preview(self.scheduler.config())?,
            Call::GameSchedulerCleanMemory { mode } => {
                if mode == MemoryCleanupMode::Disabled || self.scheduler.is_suspended() {
                    return Err(ApiError::InvalidValue);
                }
                let epoch = self.power_epoch;
                let protected: BTreeSet<_> = if self.mock {
                    BTreeSet::new()
                } else {
                    self.detect(true)
                        .await
                        .map_err(backend)?
                        .games
                        .into_iter()
                        .map(|game| game.pid)
                        .collect()
                };
                self.drain_events();
                if self.power_epoch != epoch {
                    return Err(ApiError::InvalidValue);
                }
                if !self.mock && protected.is_empty() {
                    return Err(ApiError::NoActiveGame);
                }
                self.scheduler
                    .clean_now(mode, &protected, &RealClock, &*self.service)
                    .await
                    .map_err(|error| {
                        tracing::warn!(%error, "manual game memory cleanup rejected");
                        ApiError::from(&error)
                    })?;
            }
            _ => return Err(ApiError::Unsupported),
        }
        self.publish();
        Ok(Outcome::Result(Box::new(self.service.snapshot())))
    }

    async fn pause(&mut self, paused: bool) -> Result<(), ApiError> {
        if !self.scheduler.status().enabled {
            return Err(ApiError::InvalidValue);
        }
        self.scheduler
            .set_paused(paused, &*self.service)
            .await
            .map_err(backend)?;
        self.tick().await;
        Ok(())
    }
}

fn backend(error: impl std::fmt::Display) -> ApiError {
    tracing::warn!(%error, "game scheduler request failed");
    ApiError::Backend
}

fn config_fits_ipc(config: &GameSchedulerConfig) -> bool {
    serde_json::to_vec(config).is_ok_and(|bytes| bytes.len() <= MAX_GAME_CONFIG_BYTES)
}

fn discover_library(
    mock: bool,
    store: &Mutex<GameStoreCache>,
    periodic: bool,
) -> io::Result<ScanResult> {
    if mock {
        return Ok(classify_windows_games(vec![mock_game()], true));
    }
    let mut store = store
        .lock()
        .map_err(|_| io::Error::other("game catalog lock poisoned"))?;
    if periodic {
        store.invalidate();
    }
    store.refresh()?;
    Ok(classify_cached_windows_games(&store))
}

fn mock_game() -> DiscoveredGame {
    DiscoveredGame {
        display_name: "Legion Mock Game".into(),
        executable: "legion-mock-game.exe".into(),
        full_path: None,
        source: GameSource::GameConfigStore,
    }
}

struct RealClock;
impl Clock for RealClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

#[derive(Clone, Copy, Default)]
pub(super) enum MockPower {
    #[default]
    Ac,
    Battery,
    Unknown,
}

enum AgentPower {
    Real,
    Mock(MockPower),
}
impl PowerProvider for AgentPower {
    fn on_ac(&self) -> Option<bool> {
        if let Self::Mock(source) = self {
            return match source {
                MockPower::Ac => Some(true),
                MockPower::Battery => Some(false),
                MockPower::Unknown => None,
            };
        }
        match power::power_status().ok()?.ACLineStatus {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
