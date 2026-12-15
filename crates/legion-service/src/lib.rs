mod arbitration;
mod automation;
mod presets;

use legion_common::{
    AdvancedAction, AutomationRule, ControlAction, HalError, PerformanceMode, PluginInfo,
    PowerSetting, Snapshot,
};
use legion_hal::Hardware;
use tokio::{
    sync::{Mutex, Notify, broadcast, watch},
    time::Instant,
};

use arbitration::Arbiter;
pub use arbitration::ControlOrigin;
pub use automation::{AutomationEvent, Pipelines};

pub struct LegionService<H> {
    hardware: Mutex<(H, Arbiter)>,
    state: watch::Sender<Snapshot>,
    events: broadcast::Sender<AutomationEvent>,
    lease_changed: Notify,
    #[cfg(windows)]
    monitor_requested: Notify,
    #[cfg(windows)]
    background_sampling: watch::Sender<bool>,
    gpu_clients: std::sync::Arc<watch::Sender<usize>>,
}

pub struct SamplingInterest(Option<std::sync::Arc<watch::Sender<usize>>>);

impl Drop for SamplingInterest {
    fn drop(&mut self) {
        if let Some(clients) = &self.0 {
            clients.send_modify(|count| *count -= 1);
        }
    }
}

impl<H: Hardware> LegionService<H> {
    pub fn new(hardware: H) -> Self {
        let (state, _) = watch::channel(hardware.snapshot());
        Self {
            hardware: Mutex::new((hardware, Arbiter::default())),
            state,
            events: broadcast::channel(32).0,
            lease_changed: Notify::new(),
            #[cfg(windows)]
            monitor_requested: Notify::new(),
            #[cfg(windows)]
            background_sampling: watch::channel(false).0,
            gpu_clients: std::sync::Arc::new(watch::channel(0).0),
        }
    }

    pub fn subscribe(&self, poll_gpu: bool) -> (watch::Receiver<Snapshot>, SamplingInterest) {
        let receiver = self.state.subscribe();
        let gpu_clients = poll_gpu.then(|| {
            self.gpu_clients.send_modify(|count| *count += 1);
            self.gpu_clients.clone()
        });
        #[cfg(windows)]
        self.monitor_requested.notify_one();
        (receiver, SamplingInterest(gpu_clients))
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.borrow().clone()
    }

    pub fn events(&self) -> broadcast::Receiver<AutomationEvent> {
        self.events.subscribe()
    }

    pub fn emit(&self, event: AutomationEvent) {
        let _ = self.events.send(event);
    }

    pub async fn set_performance(&self, mode: PerformanceMode) -> Result<Snapshot, HalError> {
        self.apply(ControlOrigin::User, ControlAction::Performance { mode })
            .await
    }

    pub async fn set_battery_conservation(&self, enabled: bool) -> Result<Snapshot, HalError> {
        self.apply(ControlOrigin::User, ControlAction::Conservation { enabled })
            .await
    }

    pub async fn apply_advanced(&self, action: AdvancedAction) -> Result<Snapshot, HalError> {
        self.apply(
            ControlOrigin::User,
            ControlAction::Device { command: action },
        )
        .await
    }

    pub async fn apply_power_preset(
        &self,
        limits: Vec<PowerSetting>,
    ) -> Result<Snapshot, HalError> {
        let mut controlled = self.hardware.lock().await;
        let (hardware, arbiter) = &mut *controlled;
        let before = hardware.snapshot();
        let active = before
            .advanced
            .custom_power
            .as_ref()
            .filter(|power| power.active)
            .ok_or(HalError::Unsupported)?;
        let changes = presets::plan(&active.limits, &limits)?;
        let action = |setting: PowerSetting| AdvancedAction::PowerLimit {
            limit: setting.limit,
            watts: setting.watts,
        };
        let mut applied = Vec::with_capacity(changes.len());
        let last = changes.last().map(|(requested, _)| *requested);
        // Validation above covers the entire profile before the first write.
        for (requested, previous) in changes {
            if let Err(error) = hardware.apply_advanced(action(requested)).await {
                if hardware
                    .snapshot()
                    .advanced
                    .custom_power
                    .as_ref()
                    .is_some_and(|power| {
                        power.limits.iter().any(|entry| {
                            entry.limit == previous.limit && entry.watts != previous.watts
                        })
                    })
                {
                    applied.push(previous);
                }
                for value in applied.into_iter().rev() {
                    if let Err(restore) = hardware.apply_advanced(action(value)).await {
                        tracing::warn!(%restore, "could not restore power limit after applying preset");
                    }
                }
                self.publish(hardware.snapshot());
                return Err(error);
            }
            applied.push(previous);
        }
        if let Some(requested) = last {
            arbiter.set(
                ControlAction::Device {
                    command: action(requested),
                },
                ControlOrigin::User,
                &before,
                Instant::now(),
            );
            self.lease_changed.notify_one();
        }
        Ok(self.publish(hardware.snapshot()))
    }

    pub async fn apply(
        &self,
        origin: ControlOrigin,
        action: ControlAction,
    ) -> Result<Snapshot, HalError> {
        let mut controlled = self.hardware.lock().await;
        let (hardware, arbiter) = &mut *controlled;
        let before = hardware.snapshot();
        arbiter.check(&action, &origin, Instant::now())?;
        let result = write(hardware, action.clone()).await;
        let snapshot = self.publish(hardware.snapshot());
        if result.is_ok() {
            arbiter.set(action, origin, &before, Instant::now());
            self.lease_changed.notify_one();
        }
        result.map(|()| snapshot)
    }

    pub async fn release_plugins(&self, ids: &[String]) {
        let mut controlled = self.hardware.lock().await;
        let (hardware, arbiter) = &mut *controlled;
        let restore = arbiter.release(&hardware.snapshot(), ids, Instant::now());
        for action in restore {
            if let Err(error) = write(hardware, action).await {
                tracing::warn!(%error, "could not restore state after plugin lease");
            }
        }
        self.publish(hardware.snapshot());
    }

    pub async fn expire_leases(&self) {
        loop {
            let next = self.hardware.lock().await.1.next_expiry();
            if let Some(expiry) = next {
                tokio::select! {
                    () = tokio::time::sleep_until(expiry) => self.release_plugins(&[]).await,
                    () = self.lease_changed.notified() => {},
                }
            } else {
                self.lease_changed.notified().await;
            }
        }
    }

    pub fn update_automation(&self, rules: Vec<AutomationRule>) {
        self.state.send_if_modified(|state| {
            let extensions = state.extensions.get_or_insert_with(Default::default);
            if extensions.automation == rules {
                return false;
            }
            extensions.automation = rules;
            extensions.automation_revision = extensions.automation_revision.wrapping_add(1);
            true
        });
    }

    pub fn update_plugins(
        &self,
        active: Vec<String>,
        plugins: Option<Vec<PluginInfo>>,
        log: Vec<String>,
    ) {
        self.state.send_if_modified(|state| {
            let extensions = state.extensions.get_or_insert_with(Default::default);
            if state.active_plugins == active
                && extensions.plugins == plugins
                && extensions.plugin_log == log
            {
                return false;
            }
            state.active_plugins = active;
            extensions.plugins = plugins;
            extensions.plugin_log = log;
            true
        });
    }

    fn publish(&self, mut snapshot: Snapshot) -> Snapshot {
        self.state.send_if_modified(|current| {
            snapshot.telemetry = current.telemetry;
            snapshot.active_plugins.clone_from(&current.active_plugins);
            snapshot.extensions.clone_from(&current.extensions);
            if *current == snapshot {
                return false;
            }
            current.clone_from(&snapshot);
            true
        });
        snapshot
    }
}

async fn write<H: Hardware>(hardware: &mut H, action: ControlAction) -> Result<(), HalError> {
    match action {
        ControlAction::Performance { mode }
            if hardware.snapshot().performance_modes.contains(&mode) =>
        {
            hardware.set_performance(mode).await
        }
        ControlAction::Performance { .. } => Err(HalError::Unsupported),
        ControlAction::Conservation { enabled } => hardware.set_battery_conservation(enabled).await,
        ControlAction::Device { command } => hardware.apply_advanced(command).await,
    }
}

#[cfg(windows)]
impl<H: Hardware> LegionService<H> {
    pub async fn listen(&self) {
        use legion_common::{HardwareEvent, Trigger};
        use legion_hal::backends::power::power_status;
        use tokio::sync::broadcast::error::RecvError;
        let source = self.hardware.lock().await.0.events();
        let mut last_power = None;
        if let Some(mut events) = source {
            loop {
                let trigger = match events.recv().await {
                    Ok(HardwareEvent::Suspend) => Some(Trigger::Suspend),
                    Ok(HardwareEvent::Resume) => {
                        let mut controlled = self.hardware.lock().await;
                        controlled.0.resume().await;
                        self.publish(controlled.0.snapshot());
                        Some(Trigger::Resume)
                    }
                    Ok(HardwareEvent::ThermalModeChanged) => self
                        .refresh(true)
                        .await
                        .then_some(Trigger::ThermalModeChanged),
                    Ok(HardwareEvent::DisplayChanged) => {
                        self.refresh(false).await;
                        Some(Trigger::DisplayChanged)
                    }
                    Ok(HardwareEvent::PowerSourceChanged) => {
                        self.refresh(false).await;
                        let current = match power_status().ok().map(|status| status.ACLineStatus) {
                            Some(1) => Some(Trigger::OnAc),
                            Some(0) => Some(Trigger::OnBattery),
                            _ => None,
                        };
                        if last_power == current {
                            None
                        } else {
                            last_power = current;
                            current
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        self.refresh(false).await;
                        None
                    }
                    Err(RecvError::Closed) => break,
                };
                if let Some(trigger) = trigger {
                    self.emit(trigger.into());
                }
            }
        }
        std::future::pending::<()>().await;
    }

    async fn refresh(&self, from_hotkey: bool) -> bool {
        let mut controlled = self.hardware.lock().await;
        let (hardware, arbiter) = &mut *controlled;
        let before = hardware.snapshot();
        hardware.refresh().await;
        let after = hardware.snapshot();
        let changed = before.performance_mode != after.performance_mode;
        if from_hotkey && changed {
            let action = after.performance_mode.map_or(
                ControlAction::Device {
                    command: AdvancedAction::ActivateCustomMode,
                },
                |mode| ControlAction::Performance { mode },
            );
            arbiter.set(action, ControlOrigin::User, &after, Instant::now());
        }
        self.publish(after);
        changed
    }

    pub fn set_background_sampling(&self, enabled: bool) {
        self.background_sampling.send_if_modified(|current| {
            if *current == enabled {
                return false;
            }
            *current = enabled;
            true
        });
    }

    pub async fn monitor(&self, mock: bool) {
        use legion_common::{Telemetry, Trigger};
        use legion_hal::backends::telemetry::SystemTelemetry;
        use tokio::time::{Duration, MissedTickBehavior, interval};

        let mut background = self.background_sampling.subscribe();
        loop {
            while !*background.borrow() && self.state.receiver_count() == 0 {
                tokio::select! {
                    () = self.monitor_requested.notified() => {},
                    _ = background.changed() => {},
                }
            }
            let always_sample = *background.borrow_and_update();
            tracing::debug!(always_sample, "telemetry sampling started");
            let mut source = (!mock).then(SystemTelemetry::open);
            let thermal = if mock {
                None
            } else {
                self.hardware.lock().await.0.thermal_monitor()
            };
            let mut ticks = interval(Duration::from_secs(1));
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut sample_number = 0u8;
            loop {
                tokio::select! {
                    biased;
                    _ = background.changed() => break,
                    _ = self.state.closed(), if !always_sample => break,
                    _ = ticks.tick() => {
                        if !always_sample && self.state.receiver_count() == 0 {
                            break;
                        }
                        let mut sample = if let Some(source) = source.as_mut() {
                            source.sample(always_sample || *self.gpu_clients.borrow() > 0)
                        } else {
                            Telemetry {
                                cpu_percent: Some(21 + sample_number % 12),
                                cpu_celsius: Some(52 + i32::from(sample_number % 7)),
                                cpu_mhz: Some(3100 + u32::from(sample_number % 8) * 120),
                                gpu_celsius: Some(43 + i32::from(sample_number % 5)),
                                gpu_percent: Some(15 + sample_number % 10),
                                gpu_mhz: Some(1440 + u32::from(sample_number % 5) * 45),
                                fan1_rpm: Some(1700 + u32::from(sample_number % 4) * 100),
                                fan2_rpm: Some(1600 + u32::from(sample_number % 4) * 100),
                                battery_percent: Some(72),
                            }
                        };
                        if let Some(thermal) = &thermal
                            && let Ok(readings) = tokio::time::timeout(Duration::from_millis(400), thermal.thermal_readings()).await
                        {
                            sample.cpu_celsius = readings.cpu_celsius;
                            sample.fan1_rpm = readings.fan1_rpm;
                            sample.fan2_rpm = readings.fan2_rpm;
                        }
                        self.update_telemetry(sample);
                        if always_sample && sample_number.is_multiple_of(2) {
                            self.emit(Trigger::Temperature.into());
                        }
                        if sample_number.is_multiple_of(8) {
                            self.refresh(false).await;
                        }
                        sample_number = sample_number.wrapping_add(1);
                    }
                }
            }
            self.update_telemetry(Telemetry::default());
            tracing::debug!("telemetry sampling stopped");
        }
    }

    pub async fn watch_games(&self, mut games: watch::Receiver<Vec<String>>) {
        use legion_common::Trigger;
        use std::collections::BTreeSet;
        use tokio::time::{Duration, MissedTickBehavior, interval};

        let mut previous = BTreeSet::new();
        let mut ticks = interval(Duration::from_secs(2));
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let current_games = games.borrow_and_update().clone();
            tokio::select! {
                biased;
                result = games.changed() => {
                    if result.is_err() { return; }
                    previous.retain(|name| games.borrow().contains(name));
                    continue;
                }
                _ = ticks.tick(), if !current_games.is_empty() => {}
            }
            match legion_hal::backends::processes::running(&current_games) {
                Ok(current) => {
                    for (trigger, names) in [
                        (Trigger::GameStarted, current.difference(&previous)),
                        (Trigger::GameStopped, previous.difference(&current)),
                    ] {
                        for executable in names {
                            self.emit(AutomationEvent {
                                trigger,
                                executable: Some(executable.clone()),
                            });
                        }
                    }
                    previous = current;
                }
                Err(error) => tracing::debug!(%error, "could not enumerate configured games"),
            }
        }
    }

    fn update_telemetry(&self, sample: legion_common::Telemetry) {
        self.state.send_if_modified(|state| {
            if state.telemetry == sample {
                return false;
            }
            state.telemetry = sample;
            true
        });
    }
}
