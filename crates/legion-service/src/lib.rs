//! Core agent orchestration: manual-priority arbitration, snapshots, automation, and game scheduling.

mod arbitration;
mod automation;
pub mod game_scheduler;
mod gpu_oc;
#[cfg(windows)]
pub mod overlay_config;
#[cfg(windows)]
pub mod plugin_discovery;
mod power_profiles;
mod presets;
#[cfg(any(windows, test))]
mod user_config;

use legion_common::{
    AdvancedAction, AutomationRule, ControlAction, HalError, PerformanceMode, PluginInfo,
    PowerSetting, Snapshot,
    game_scheduler::{GameSchedulerPhase, GameSchedulerStatus},
    overlay::OverlayStatus,
};
use legion_hal::Hardware;
use tokio::{
    sync::{Mutex, Notify, broadcast, watch},
    time::Instant,
};

use arbitration::Arbiter;
pub use arbitration::ControlOrigin;
pub use automation::{AutomationEvent, Pipelines};
use game_scheduler::ManualOverrideEvent;
#[cfg(any(windows, test))]
use game_scheduler::SoftwareMode;

pub struct LegionService<H> {
    hardware: Mutex<(H, Arbiter, gpu_oc::Guard)>,
    profiles: std::sync::Mutex<power_profiles::Store>,
    gpu_changed: Notify,
    state: watch::Sender<Snapshot>,
    control_state: watch::Sender<(Option<PerformanceMode>, Option<bool>)>,
    events: broadcast::Sender<AutomationEvent>,
    lease_changed: Notify,
    manual_overrides: broadcast::Sender<ManualOverrideEvent>,
    #[cfg(any(windows, test))]
    recent_software_mode: std::sync::Mutex<Option<(SoftwareMode, Instant)>>,
    #[cfg(windows)]
    background_sampling: watch::Sender<bool>,
    demand: std::sync::Arc<watch::Sender<DemandCounts>>,
    game_active: watch::Sender<bool>,
}

/// Declares which telemetry and control polling paths a subscriber actually needs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TelemetryDemand {
    pub control_refresh: bool,
    pub cpu_freq: bool,
    pub wmi_thermal: bool,
    pub gpu_metrics: bool,
    pub gpu_power: bool,
    pub gpu_processes: bool,
}

impl TelemetryDemand {
    pub const fn full() -> Self {
        Self {
            control_refresh: true,
            cpu_freq: true,
            wmi_thermal: true,
            gpu_metrics: true,
            gpu_power: true,
            gpu_processes: true,
        }
    }

    pub const fn dashboard() -> Self {
        Self {
            control_refresh: true,
            cpu_freq: true,
            wmi_thermal: true,
            gpu_metrics: true,
            gpu_power: false,
            gpu_processes: false,
        }
    }

    pub const fn passive() -> Self {
        Self {
            control_refresh: true,
            cpu_freq: false,
            wmi_thermal: false,
            gpu_metrics: false,
            gpu_power: false,
            gpu_processes: false,
        }
    }

    pub fn overlay(metrics: legion_common::overlay::OverlayMetrics) -> Self {
        Self {
            control_refresh: false,
            cpu_freq: metrics.cpu_mhz,
            wmi_thermal: metrics.cpu_celsius || metrics.cpu_fan_rpm || metrics.gpu_fan_rpm,
            gpu_metrics: metrics.gpu_mhz
                || metrics.gpu_percent
                || metrics.gpu_celsius
                || metrics.gpu_vram_percent,
            gpu_power: metrics.gpu_power,
            gpu_processes: false,
        }
    }
}

#[derive(Default)]
struct DemandCounts {
    subscribers: usize,
    control_refresh: usize,
    cpu_freq: usize,
    wmi_thermal: usize,
    gpu_metrics: usize,
    gpu_power: usize,
    gpu_processes: usize,
}

impl DemandCounts {
    fn add(&mut self, demand: TelemetryDemand) {
        self.subscribers += 1;
        if demand.control_refresh {
            self.control_refresh += 1;
        }
        if demand.cpu_freq {
            self.cpu_freq += 1;
        }
        if demand.wmi_thermal {
            self.wmi_thermal += 1;
        }
        if demand.gpu_metrics {
            self.gpu_metrics += 1;
        }
        if demand.gpu_power {
            self.gpu_power += 1;
        }
        if demand.gpu_processes {
            self.gpu_processes += 1;
        }
    }

    fn remove(&mut self, demand: TelemetryDemand) {
        self.subscribers -= 1;
        if demand.control_refresh {
            self.control_refresh -= 1;
        }
        if demand.cpu_freq {
            self.cpu_freq -= 1;
        }
        if demand.wmi_thermal {
            self.wmi_thermal -= 1;
        }
        if demand.gpu_metrics {
            self.gpu_metrics -= 1;
        }
        if demand.gpu_power {
            self.gpu_power -= 1;
        }
        if demand.gpu_processes {
            self.gpu_processes -= 1;
        }
    }

    fn aggregate(&self) -> TelemetryDemand {
        TelemetryDemand {
            control_refresh: self.control_refresh > 0,
            cpu_freq: self.cpu_freq > 0,
            wmi_thermal: self.wmi_thermal > 0,
            gpu_metrics: self.gpu_metrics > 0,
            gpu_power: self.gpu_power > 0,
            gpu_processes: self.gpu_processes > 0,
        }
    }

    #[cfg(windows)]
    fn trim_full(&self) -> Option<bool> {
        (self.control_refresh == 0).then_some(self.subscribers == 0)
    }
}

pub struct SamplingInterest {
    counts: std::sync::Arc<watch::Sender<DemandCounts>>,
    demand: TelemetryDemand,
}

impl Drop for SamplingInterest {
    fn drop(&mut self) {
        self.counts.send_modify(|counts| counts.remove(self.demand));
    }
}

impl<H: Hardware> LegionService<H> {
    pub fn new(hardware: H) -> Self {
        let snapshot = hardware.snapshot();
        let control_state =
            watch::channel((snapshot.performance_mode, snapshot.battery_conservation)).0;
        let (state, _) = watch::channel(snapshot);
        Self {
            hardware: Mutex::new((hardware, Arbiter::default(), gpu_oc::Guard::default())),
            profiles: std::sync::Mutex::new(power_profiles::Store::default()),
            gpu_changed: Notify::new(),
            state,
            control_state,
            events: broadcast::channel(32).0,
            lease_changed: Notify::new(),
            manual_overrides: broadcast::channel(32).0,
            #[cfg(any(windows, test))]
            recent_software_mode: std::sync::Mutex::new(None),
            #[cfg(windows)]
            background_sampling: watch::channel(false).0,
            demand: std::sync::Arc::new(watch::channel(DemandCounts::default()).0),
            game_active: watch::channel(false).0,
        }
    }

    pub fn subscribe(&self, poll_gpu: bool) -> (watch::Receiver<Snapshot>, SamplingInterest) {
        self.subscribe_telemetry(if poll_gpu {
            TelemetryDemand::full()
        } else {
            TelemetryDemand::passive()
        })
    }

    pub fn subscribe_telemetry(
        &self,
        demand: TelemetryDemand,
    ) -> (watch::Receiver<Snapshot>, SamplingInterest) {
        let receiver = self.state.subscribe();
        self.demand.send_modify(|counts| counts.add(demand));
        (
            receiver,
            SamplingInterest {
                counts: self.demand.clone(),
                demand,
            },
        )
    }

    pub fn telemetry_demand(&self) -> TelemetryDemand {
        self.demand.borrow().aggregate()
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.borrow().clone()
    }

    pub fn control_state(&self) -> watch::Receiver<(Option<PerformanceMode>, Option<bool>)> {
        self.control_state.subscribe()
    }

    pub fn set_agent_version(&self, version: &str) {
        self.state
            .send_modify(|state| state.agent_version = Some(version.into()));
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
        self.apply_power_preset_with_origin(ControlOrigin::User, limits)
            .await
    }

    pub async fn apply_power_preset_with_origin(
        &self,
        origin: ControlOrigin,
        limits: Vec<PowerSetting>,
    ) -> Result<Snapshot, HalError> {
        if !matches!(origin, ControlOrigin::User | ControlOrigin::GameScheduler) {
            return Err(HalError::Unsupported);
        }
        let mut controlled = self.hardware.lock().await;
        let (hardware, arbiter, gpu) = &mut *controlled;
        let before = hardware.snapshot().advanced.custom_power;
        let result = self.write_limits(hardware, arbiter, &origin, &limits).await;
        let snapshot = self.publish(gpu.snapshot(hardware.snapshot()));
        if result.is_ok()
            && origin == ControlOrigin::User
            && before != snapshot.advanced.custom_power
        {
            let _ = self.manual_overrides.send(ManualOverrideEvent::ThermalMode);
        }
        result.map(|()| snapshot)
    }

    /// Writes a validated set of Custom-mode limits while the hardware lock is held, rolling
    /// back on a failed write. The caller publishes the resulting snapshot.
    async fn write_limits(
        &self,
        hardware: &mut H,
        arbiter: &mut Arbiter,
        origin: &ControlOrigin,
        limits: &[PowerSetting],
    ) -> Result<(), HalError> {
        let before = hardware.snapshot();
        let active = before
            .advanced
            .custom_power
            .as_ref()
            .filter(|power| power.active)
            .ok_or(HalError::Unsupported)?;
        let changes = presets::plan(&active.limits, limits)?;
        let action = |setting: PowerSetting| AdvancedAction::PowerLimit {
            limit: setting.limit,
            watts: setting.watts,
        };
        let mut applied = Vec::with_capacity(changes.len());
        let last = changes.last().map(|(requested, _)| *requested);
        if let Some(requested) = last {
            arbiter.check(
                &ControlAction::Device {
                    command: action(requested),
                },
                origin,
                Instant::now(),
            )?;
        }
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
                return Err(error);
            }
            applied.push(previous);
        }
        if let Some(requested) = last {
            arbiter.set(
                ControlAction::Device {
                    command: action(requested),
                },
                origin.clone(),
                &before,
                Instant::now(),
            );
            self.lease_changed.notify_one();
        }
        Ok(())
    }

    pub async fn apply(
        &self,
        origin: ControlOrigin,
        action: ControlAction,
    ) -> Result<Snapshot, HalError> {
        if matches!(&action, ControlAction::Device { command }
            if ((matches!(command, AdvancedAction::RestartDiscreteGpu) || command.is_gpu_oc() || command.is_cpu_oc()) && origin != ControlOrigin::User)
                || (command.is_peripheral_lock() && !matches!(origin, ControlOrigin::User | ControlOrigin::GameScheduler)))
        {
            return Err(HalError::Unsupported);
        }
        let mut controlled = self.hardware.lock().await;
        let (hardware, arbiter, gpu) = &mut *controlled;
        let before = hardware.snapshot();
        arbiter.check(&action, &origin, Instant::now())?;
        let mut result = match &action {
            ControlAction::Device { command } if command.is_gpu_oc() => {
                gpu.command(hardware, command).await
            }
            _ => write(hardware, action.clone()).await,
        };
        if matches!(
            action,
            ControlAction::Performance { .. }
                | ControlAction::Device {
                    command: AdvancedAction::ActivateCustomMode
                }
        ) {
            hardware.refresh_gpu_oc(false).await;
            gpu.reconcile(hardware, false).await;
        }
        self.gpu_changed.notify_one();
        if result.is_ok() {
            // Entering Custom from the UI or an automation rule loads the active profile. The
            // game scheduler writes its own resolved profile and tracks exact expected state.
            let load_profile = matches!(
                action,
                ControlAction::Device {
                    command: AdvancedAction::ActivateCustomMode
                }
            ) && matches!(origin, ControlOrigin::User | ControlOrigin::Pipeline);
            if let ControlAction::Performance { mode } = action
                && origin != ControlOrigin::GameScheduler
            {
                self.link_power_plan(mode);
                self.set_power_profile_apply_failed(false);
            }
            self.record_write(&action, &origin);
            arbiter.set(action, origin.clone(), &before, Instant::now());
            self.lease_changed.notify_one();
            if load_profile {
                result = self.write_active_profile(hardware, arbiter, &origin).await;
                self.set_power_profile_apply_failed(result.is_err());
            }
        }
        let snapshot = self.publish(gpu.snapshot(hardware.snapshot()));
        result.map(|()| snapshot)
    }

    pub async fn release_plugins(&self, ids: &[String]) {
        let mut controlled = self.hardware.lock().await;
        let (hardware, arbiter, gpu) = &mut *controlled;
        let restore = arbiter.release(&hardware.snapshot(), ids, Instant::now());
        for action in restore {
            match write(hardware, action.clone()).await {
                Ok(()) => {
                    self.record_software_mode(&action);
                    if matches!(
                        action,
                        ControlAction::Performance { .. }
                            | ControlAction::Device {
                                command: AdvancedAction::ActivateCustomMode
                            }
                    ) {
                        hardware.refresh_gpu_oc(false).await;
                        gpu.reconcile(hardware, false).await;
                        self.gpu_changed.notify_one();
                    }
                }
                Err(error) => tracing::warn!(%error, "could not restore state after plugin lease"),
            }
        }
        self.publish(gpu.snapshot(hardware.snapshot()));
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

    #[cfg(windows)]
    pub async fn refresh_controls(&self) {
        self.refresh(false).await;
    }

    pub fn game_manual_overrides(&self) -> broadcast::Receiver<ManualOverrideEvent> {
        self.manual_overrides.subscribe()
    }

    pub fn update_game_scheduler_status(&self, status: GameSchedulerStatus) {
        let active = status.phase == GameSchedulerPhase::Active;
        self.state.send_if_modified(|state| {
            let extensions = state.extensions.get_or_insert_with(Default::default);
            if extensions.game_scheduler.as_ref() == Some(&status) {
                return false;
            }
            extensions.game_scheduler = Some(status);
            true
        });
        self.game_active.send_if_modified(|previous| {
            if *previous == active {
                return false;
            }
            *previous = active;
            true
        });
    }

    pub fn game_activity(&self) -> watch::Receiver<bool> {
        self.game_active.subscribe()
    }

    pub fn update_overlay_status(&self, status: OverlayStatus) {
        self.state.send_if_modified(|state| {
            let extensions = state.extensions.get_or_insert_with(Default::default);
            if extensions.overlay == Some(status) {
                return false;
            }
            extensions.overlay = Some(status);
            true
        });
    }

    fn record_write(&self, action: &ControlAction, origin: &ControlOrigin) {
        self.record_software_mode(action);
        if *origin == ControlOrigin::User
            && let Some(event) = ManualOverrideEvent::from_action(action)
        {
            let _ = self.manual_overrides.send(event);
        }
    }

    fn record_software_mode(&self, action: &ControlAction) {
        #[cfg(any(windows, test))]
        if let Some(mode) = SoftwareMode::from_action(action) {
            *self.recent_software_mode.lock().unwrap() = Some((mode, Instant::now()));
        }
        #[cfg(not(any(windows, test)))]
        let _ = action;
    }

    #[cfg(any(windows, test))]
    fn is_external_thermal_change(
        &self,
        before: &Snapshot,
        after: &Snapshot,
        now: Instant,
    ) -> bool {
        let before = SoftwareMode::from_snapshot(before);
        let after = SoftwareMode::from_snapshot(after);
        let Some(after) = after.filter(|mode| Some(*mode) != before) else {
            return false;
        };
        let recent = self.recent_software_mode.lock().unwrap().take();
        !recent.is_some_and(|(target, written)| {
            target == after
                && now.saturating_duration_since(written) < std::time::Duration::from_millis(1500)
        })
    }

    pub fn update_host_settings(&self, settings: legion_common::HostSettings) -> Snapshot {
        self.state.send_if_modified(|state| {
            let extensions = state.extensions.get_or_insert_with(Default::default);
            if extensions.host_settings.as_ref() == Some(&settings) {
                return false;
            }
            extensions.host_settings = Some(settings);
            true
        });
        self.snapshot()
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
        plugin_ui: Vec<legion_common::plugin_ui::UiContribution>,
    ) {
        self.state.send_if_modified(|state| {
            let extensions = state.extensions.get_or_insert_with(Default::default);
            if state.active_plugins == active
                && extensions.plugins == plugins
                && extensions.plugin_log == log
                && extensions.plugin_ui == plugin_ui
            {
                return false;
            }
            state.active_plugins = active;
            extensions.plugins = plugins;
            extensions.plugin_log = log;
            extensions.plugin_ui = plugin_ui;
            true
        });
    }

    fn publish(&self, mut snapshot: Snapshot) -> Snapshot {
        self.state.send_if_modified(|current| {
            snapshot.telemetry = current.telemetry;
            snapshot
                .advanced
                .discrete_gpu
                .clone_from(&current.advanced.discrete_gpu);
            snapshot.active_plugins.clone_from(&current.active_plugins);
            snapshot.agent_version.clone_from(&current.agent_version);
            snapshot.extensions.clone_from(&current.extensions);
            if *current == snapshot {
                return false;
            }
            let control = (snapshot.performance_mode, snapshot.battery_conservation);
            let control_changed =
                (current.performance_mode, current.battery_conservation) != control;
            current.clone_from(&snapshot);
            if control_changed {
                self.control_state.send_replace(control);
            }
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
        let mut last_resume: Option<Instant> = None;
        let mut last_refresh_hotkey: Option<Instant> = None;
        if let Some(mut events) = source {
            loop {
                let trigger = match events.recv().await {
                    Ok(HardwareEvent::Suspend) => {
                        last_resume = None;
                        self.hardware.lock().await.2.suspend();
                        self.gpu_changed.notify_one();
                        Some(Trigger::Suspend)
                    }
                    Ok(HardwareEvent::Resume) => {
                        // The native window and WMI can both report the same wake.
                        if last_resume
                            .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(5))
                        {
                            continue;
                        }
                        last_resume = Some(Instant::now());
                        let mut controlled = self.hardware.lock().await;
                        let (hw, _, gpu) = &mut *controlled;
                        hw.resume().await;
                        hw.refresh_gpu_oc(false).await;
                        gpu.reconcile(hw, true).await;
                        self.gpu_changed.notify_one();
                        self.publish(gpu.snapshot(hw.snapshot()));
                        Some(Trigger::Resume)
                    }
                    Ok(HardwareEvent::ThermalModeChanged) => self
                        .refresh(true)
                        .await
                        .then_some(Trigger::ThermalModeChanged),
                    Ok(HardwareEvent::PeripheralLocksChanged) => {
                        self.sync_hotkeys(false, true).await;
                        None
                    }
                    Ok(HardwareEvent::WhiteBacklightChanged) => {
                        self.sync_hotkeys(true, false).await;
                        None
                    }
                    Ok(HardwareEvent::UtilityHotkey) => {
                        self.sync_hotkeys(true, true).await;
                        None
                    }
                    Ok(HardwareEvent::RefreshRateHotkey) => {
                        let now = Instant::now();
                        if last_refresh_hotkey.is_some_and(|last| {
                            now.duration_since(last) < std::time::Duration::from_millis(600)
                        }) {
                            continue;
                        }
                        last_refresh_hotkey = Some(now);
                        let mut controlled = self.hardware.lock().await;
                        controlled.0.refresh_rate_hotkey().await;
                        self.publish(controlled.2.snapshot(controlled.0.snapshot()));
                        None
                    }
                    Ok(HardwareEvent::DisplayChanged) => {
                        self.refresh(false).await;
                        Some(Trigger::DisplayChanged)
                    }
                    Ok(HardwareEvent::PowerSourceChanged) => {
                        {
                            let mut controlled = self.hardware.lock().await;
                            let (hw, _, gpu) = &mut *controlled;
                            hw.refresh_gpu_oc(false).await;
                            gpu.reconcile(hw, false).await;
                            self.gpu_changed.notify_one();
                            self.publish(gpu.snapshot(hw.snapshot()));
                        }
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

    async fn sync_hotkeys(&self, backlight: bool, locks: bool) {
        for delay_ms in [0u64, 150] {
            if delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            }
            let mut controlled = self.hardware.lock().await;
            if backlight {
                controlled.0.refresh_white_backlight().await;
            }
            if locks {
                controlled.0.refresh_peripheral_locks().await;
            }
            self.publish(controlled.2.snapshot(controlled.0.snapshot()));
        }
    }

    async fn refresh(&self, from_hotkey: bool) -> bool {
        let mut controlled = self.hardware.lock().await;
        let (hardware, arbiter, gpu) = &mut *controlled;
        let before = hardware.snapshot();
        hardware.refresh().await;
        let current = hardware.snapshot();
        if from_hotkey
            || SoftwareMode::from_snapshot(&before) != SoftwareMode::from_snapshot(&current)
        {
            hardware.refresh_gpu_oc(false).await;
        }
        gpu.reconcile(hardware, false).await;
        self.gpu_changed.notify_one();
        let after = gpu.snapshot(hardware.snapshot());
        let now = Instant::now();
        let external = from_hotkey && self.is_external_thermal_change(&before, &after, now);
        if external && let Some(mode) = SoftwareMode::from_snapshot(&after) {
            arbiter.set(mode.action(), ControlOrigin::User, &after, now);
            let _ = self.manual_overrides.send(ManualOverrideEvent::ThermalMode);
            if let SoftwareMode::Standard(mode) = mode {
                self.link_power_plan(mode);
                self.set_power_profile_apply_failed(false);
            }
            // Fn+Q into Custom loads the active profile like the UI does.
            if mode == SoftwareMode::Custom {
                let result = self
                    .write_active_profile(hardware, arbiter, &ControlOrigin::User)
                    .await;
                self.set_power_profile_apply_failed(result.is_err());
                if let Err(error) = result {
                    tracing::warn!(%error, "could not apply the active power profile after Fn+Q");
                }
                self.publish(gpu.snapshot(hardware.snapshot()));
                return external;
            }
        }
        self.publish(after);
        external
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
        const IDLE_TRIM_DELAY: std::time::Duration = std::time::Duration::from_secs(10);
        let memory = self.monitor_memory(mock, IDLE_TRIM_DELAY, |full_trim| {
            if full_trim {
                let trimmed = legion_hal::backends::memory::trim_current_process();
                tracing::debug!(trimmed, "idle memory trim completed");
            } else {
                let free_block_bytes = legion_hal::backends::memory::compact_current_process_heap();
                tracing::debug!(
                    free_block_bytes,
                    "overlay steady-state heap check completed"
                );
            }
        });
        tokio::join!(self.monitor_telemetry(mock), memory);
    }

    async fn monitor_memory<F: FnMut(bool)>(
        &self,
        mock: bool,
        idle_trim_delay: std::time::Duration,
        mut on_idle_trim: F,
    ) {
        use tokio::time::{Duration, Instant, sleep_until, timeout};

        let mut demand = self.demand.subscribe();
        let mut game_active = self.game_active.subscribe();
        let mut previous_mode = None;
        let mut deadline = None;
        loop {
            let mode = demand.borrow_and_update().trim_full();
            if mode != previous_mode {
                deadline = mode.map(|_| Instant::now() + idle_trim_delay);
                previous_mode = mode;
            }
            tokio::select! {
                biased;
                _ = game_active.changed() => {
                    deadline = mode.map(|_| Instant::now() + idle_trim_delay);
                }
                _ = demand.changed() => {}
                () = async {
                    match deadline {
                        Some(at) => sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => {
                    deadline = None;
                    let Some(full) = mode else { continue };
                    let still_settled = || {
                        game_active.has_changed().is_ok_and(|changed| !changed)
                            && demand.borrow().trim_full() == mode
                    };
                    if !mock && still_settled() {
                        let wmi = self.hardware.lock().await.0.thermal_monitor();
                        let need_thermal = *self.background_sampling.borrow()
                            || demand.borrow().wmi_thermal > 0;
                        if let Some(wmi) = wmi && (full || !need_thermal) && still_settled() {
                            let _ = timeout(Duration::from_secs(2), wmi.free_unused_com()).await;
                        }
                    }
                    if still_settled() {
                        on_idle_trim(full);
                    } else {
                        deadline = Some(Instant::now() + idle_trim_delay);
                    }
                }
            }
        }
    }

    async fn monitor_telemetry(&self, mock: bool) {
        use legion_common::{Telemetry, Trigger};
        use legion_hal::backends::{
            gpu,
            telemetry::{SampleRequest, SystemTelemetry},
            wmi::ThermalReadings,
        };
        use tokio::time::{Duration, MissedTickBehavior, interval};

        let mut background = self.background_sampling.subscribe();
        let mut subscribers = self.demand.subscribe();
        loop {
            while !*background.borrow_and_update()
                && subscribers.borrow_and_update().subscribers == 0
            {
                tokio::select! {
                    _ = subscribers.changed() => {},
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
            let mut sensors = ThermalReadings::default();
            loop {
                tokio::select! {
                    biased;
                    _ = background.changed() => break,
                    _ = subscribers.changed(), if !always_sample => {
                        if subscribers.borrow().subscribers == 0 {
                            break;
                        }
                    }
                    _ = ticks.tick() => {
                        if !always_sample && subscribers.borrow().subscribers == 0 {
                            break;
                        }
                        let demand = self.telemetry_demand();
                        let sample_request = SampleRequest {
                            cpu_freq: demand.cpu_freq,
                            gpu: gpu::SampleRequest {
                                metrics: demand.gpu_metrics,
                                power: demand.gpu_power,
                                processes: demand.gpu_processes,
                            },
                        };
                        let need_thermal = always_sample || demand.wmi_thermal;
                        let (mut sample, gpu) = if let Some(source) = source.as_mut() {
                            source.sample(sample_request)
                        } else {
                            let poll_gpu = demand.gpu_metrics;
                            (Telemetry {
                                cpu_percent: Some(21 + sample_number % 12),
                                cpu_celsius: need_thermal.then(|| 52 + i32::from(sample_number % 7)),
                                cpu_mhz: demand.cpu_freq.then(|| 3100 + u32::from(sample_number % 8) * 120),
                                gpu_celsius: poll_gpu.then(|| 43 + i32::from(sample_number % 5)),
                                gpu_percent: poll_gpu.then(|| 15 + sample_number % 10),
                                gpu_mhz: poll_gpu.then(|| 1440 + u32::from(sample_number % 5) * 45),
                                gpu_power_mw: demand.gpu_power.then(|| 18_000 + u32::from(sample_number % 8) * 1800),
                                gpu_vram_percent: poll_gpu.then(|| 12 + sample_number % 17),
                                gpu_vram_used_mb: poll_gpu.then(|| 8192 * u32::from(12 + sample_number % 17) / 100),
                                gpu_vram_total_mb: poll_gpu.then_some(8192),
                                memory_percent: Some(46 + sample_number % 6),
                                memory_used_mb: Some(15_100 + u32::from(sample_number % 6) * 180),
                                memory_total_mb: Some(32_768),
                                memory_mhz: Some(5200),
                                fan1_rpm: need_thermal.then(|| 1700 + u32::from(sample_number % 4) * 100),
                                fan2_rpm: need_thermal.then(|| 1600 + u32::from(sample_number % 4) * 100),
                                battery_percent: Some(72),
                                motherboard_celsius: need_thermal.then_some(38),
                            }, demand.gpu_processes.then(|| legion_common::DiscreteGpu {
                                state: legion_common::GpuRuntimeState::Active,
                                processes: Some(vec![legion_common::GpuProcess { pid: 1234, name: "MockGpuApp.exe".into() }]),
                            }))
                        };
                        if need_thermal {
                            if let Some(thermal) = &thermal {
                                if sample_number.is_multiple_of(4) {
                                    sensors = tokio::time::timeout(Duration::from_millis(400), thermal.thermal_readings())
                                        .await.unwrap_or_default();
                                }
                                sample.cpu_celsius = sensors.cpu_celsius;
                                sample.fan1_rpm = sensors.fan1_rpm;
                                sample.motherboard_celsius = sensors.motherboard_celsius;
                                sample.fan2_rpm = sensors.fan2_rpm;
                            }
                        } else {
                            sensors = ThermalReadings::default();
                        }
                        self.update_telemetry(sample, gpu);
                        if always_sample && sample_number.is_multiple_of(2) {
                            self.emit(Trigger::Temperature.into());
                        }
                        if demand.control_refresh {
                            if sample_number.is_multiple_of(8) {
                                self.refresh(false).await;
                            } else if sample_number.is_multiple_of(2) {
                                let mut controlled = self.hardware.lock().await;
                                controlled.0.refresh_white_backlight().await;
                                controlled.0.refresh_peripheral_locks().await;
                                self.publish(controlled.2.snapshot(controlled.0.snapshot()));
                            }
                        }
                        sample_number = sample_number.wrapping_add(1);
                    }
                }
            }
            drop(source);
            drop(thermal);
            self.update_telemetry(Telemetry::default(), None);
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

    fn update_telemetry(
        &self,
        sample: legion_common::Telemetry,
        gpu: Option<legion_common::DiscreteGpu>,
    ) {
        self.state.send_if_modified(|state| {
            if state.telemetry == sample && state.advanced.discrete_gpu == gpu {
                return false;
            }
            state.telemetry = sample;
            state.advanced.discrete_gpu = gpu;
            true
        });
    }
}

#[cfg(test)]
mod preset_transactions {
    use super::*;
    use legion_common::PowerLimit;
    use legion_hal::MockHardware;

    struct InjectFailure {
        inner: MockHardware,
        attempts: Vec<PowerLimit>,
        fail_limit_at: Option<usize>,
        fail_fan: bool,
    }

    impl Hardware for InjectFailure {
        fn snapshot(&self) -> Snapshot {
            self.inner.snapshot()
        }
        async fn refresh(&mut self) {}
        async fn resume(&mut self) {}
        async fn set_performance(&mut self, mode: PerformanceMode) -> Result<(), HalError> {
            self.inner.set_performance(mode).await
        }
        async fn set_battery_conservation(&mut self, enabled: bool) -> Result<(), HalError> {
            self.inner.set_battery_conservation(enabled).await
        }
        async fn apply_advanced(&mut self, action: AdvancedAction) -> Result<(), HalError> {
            if let AdvancedAction::PowerLimit { limit, .. } = action {
                self.attempts.push(limit);
                self.inner.apply_advanced(action).await?;
                if self.fail_limit_at == Some(self.attempts.len()) {
                    // Simulate a firmware write that changed the setting but failed verification.
                    return Err(HalError::Backend("injected readback failure".into()));
                }
                Ok(())
            } else {
                let fan_write = matches!(action, AdvancedAction::FanTable { .. });
                self.inner.apply_advanced(action).await?;
                if fan_write && std::mem::take(&mut self.fail_fan) {
                    return Err(HalError::Backend("injected fan readback failure".into()));
                }
                Ok(())
            }
        }
    }

    #[tokio::test]
    async fn rolls_back_four_limit_preset_in_reverse_order() {
        use PowerLimit::*;
        let service = LegionService::new(InjectFailure {
            inner: MockHardware::default(),
            attempts: Vec::new(),
            fail_limit_at: Some(4),
            fail_fan: false,
        });
        let before = service
            .apply_advanced(AdvancedAction::ActivateCustomMode)
            .await
            .unwrap();
        let limits = [
            (CpuPl1, 65),
            (CpuTempLimit, 95),
            (CpuPl2, 110),
            (CpuPeak, 120),
        ]
        .into_iter()
        .map(|(limit, watts)| PowerSetting { limit, watts })
        .collect();
        assert!(matches!(
            service.apply_power_preset(limits).await,
            Err(HalError::Backend(_))
        ));
        let hardware = &service.hardware.lock().await.0;
        assert_eq!(
            hardware.attempts,
            [
                CpuPeak,
                CpuPl2,
                CpuPl1,
                CpuTempLimit,
                CpuTempLimit,
                CpuPl1,
                CpuPl2,
                CpuPeak
            ]
        );
        assert_eq!(
            hardware.snapshot().advanced.custom_power,
            before.advanced.custom_power
        );
    }

    #[tokio::test]
    async fn failed_profile_switch_restores_hardware_and_only_commits_on_retry() {
        use legion_common::{PowerPlan, ProfileChanges, ProfileFan};

        let service = LegionService::new(InjectFailure {
            inner: MockHardware::default(),
            attempts: Vec::new(),
            fail_limit_at: None,
            fail_fan: false,
        });
        service.initialize_power_profiles(None).await;
        service
            .apply_advanced(AdvancedAction::ActivateCustomMode)
            .await
            .unwrap();
        let created = service
            .save_power_profile(
                None,
                "Game".into(),
                ProfileChanges {
                    limits: Some(vec![PowerSetting {
                        limit: PowerLimit::CpuPl1,
                        watts: 50,
                    }]),
                    fan: Some(ProfileFan::Table {
                        levels: [1, 1, 2, 3, 4, 5, 6, 8, 9, 10],
                    }),
                    power_plan: Some(PowerPlan::Quiet),
                },
            )
            .await
            .unwrap();
        let profiles = created.extensions.unwrap().power_profiles.unwrap();
        let candidate = profiles.profiles[1].id.clone();
        let before = service.snapshot();
        let previous_plan = service.active_power_plan();
        service.hardware.lock().await.0.fail_fan = true;
        assert!(
            service
                .set_active_power_profile(candidate.clone())
                .await
                .is_err()
        );
        assert_eq!(service.snapshot(), before);
        assert_eq!(service.active_power_plan(), previous_plan);

        let applied = service
            .set_active_power_profile(candidate.clone())
            .await
            .unwrap();
        assert_eq!(
            applied.extensions.unwrap().power_profiles.unwrap().active,
            candidate
        );
        assert_eq!(
            service.active_power_plan().as_deref(),
            PowerPlan::Quiet.guid()
        );
        assert_eq!(applied.advanced.custom_power.unwrap().limits[0].watts, 50);
    }

    #[tokio::test]
    async fn a_profile_failure_on_custom_entry_is_reported_and_can_be_retried() {
        use legion_common::{
            DEFAULT_POWER_PROFILE_ID, DEFAULT_POWER_PROFILE_NAME, ProfileChanges, ProfileFan,
        };

        let service = LegionService::new(InjectFailure {
            inner: MockHardware::default(),
            attempts: Vec::new(),
            fail_limit_at: None,
            fail_fan: true,
        });
        service.initialize_power_profiles(None).await;
        service
            .save_power_profile(
                Some(DEFAULT_POWER_PROFILE_ID.into()),
                DEFAULT_POWER_PROFILE_NAME.into(),
                ProfileChanges {
                    fan: Some(ProfileFan::Table {
                        levels: [1, 1, 2, 3, 4, 5, 6, 8, 9, 10],
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(
            service
                .apply_advanced(AdvancedAction::ActivateCustomMode)
                .await
                .is_err()
        );
        let failed = service.snapshot();
        assert!(failed.advanced.custom_power.unwrap().active);
        assert!(failed.extensions.unwrap().power_profile_apply_failed);
        let retried = service
            .set_active_power_profile(DEFAULT_POWER_PROFILE_ID.into())
            .await
            .unwrap();
        assert!(!retried.extensions.unwrap().power_profile_apply_failed);
    }
}

#[cfg(test)]
#[tokio::test]
async fn only_manual_cpu_overclock_commands_reach_the_device() {
    let service = LegionService::new(legion_hal::MockHardware::default());
    service
        .set_performance(PerformanceMode::Performance)
        .await
        .unwrap();
    for origin in [
        ControlOrigin::GameScheduler,
        ControlOrigin::Pipeline,
        ControlOrigin::Plugin("test".into()),
    ] {
        let action = ControlAction::Device {
            command: AdvancedAction::SetCpuOverclock { enabled: true },
        };
        assert!(matches!(
            service.apply(origin, action).await,
            Err(HalError::Unsupported)
        ));
    }
    assert!(!service.snapshot().advanced.cpu_oc.unwrap().reboot_required);
    let enabled = service
        .apply_advanced(AdvancedAction::SetCpuOverclock { enabled: true })
        .await
        .unwrap();
    assert!(enabled.advanced.cpu_oc.unwrap().enabled);
}

#[cfg(test)]
#[test]
fn subscription_demand_tracks_gpu_metrics_processes_and_control_refresh() {
    let service = LegionService::new(legion_hal::MockHardware::default());
    let (_battery, _passive) = service.subscribe(false);
    assert_eq!(service.telemetry_demand(), TelemetryDemand::passive());

    let (overlay, overlay_interest) = service.subscribe_telemetry(TelemetryDemand::overlay(
        legion_common::overlay::OverlayMetrics {
            gpu_power: false,
            ..Default::default()
        },
    ));
    assert!(service.telemetry_demand().gpu_metrics);
    assert!(!service.telemetry_demand().gpu_power);
    assert!(!service.telemetry_demand().gpu_processes);
    assert!(service.telemetry_demand().control_refresh);

    drop((_battery, _passive));
    assert!(!service.telemetry_demand().control_refresh);
    assert!(!service.telemetry_demand().wmi_thermal);

    let (gpu_page, gpu_interest) = service.subscribe(true);
    assert!(service.telemetry_demand().gpu_processes);
    assert!(service.telemetry_demand().gpu_power);
    drop((gpu_page, gpu_interest, overlay, overlay_interest));
    assert_eq!(service.telemetry_demand(), TelemetryDemand::default());

    let dashboard = service.subscribe_telemetry(TelemetryDemand::dashboard());
    assert!(service.telemetry_demand().gpu_metrics);
    assert!(!service.telemetry_demand().gpu_power);
    assert!(!service.telemetry_demand().gpu_processes);
    drop(dashboard);

    let _power_only = service.subscribe_telemetry(TelemetryDemand::overlay(
        legion_common::overlay::OverlayMetrics {
            gpu_mhz: false,
            gpu_percent: false,
            gpu_vram_percent: false,
            gpu_power: true,
            ..Default::default()
        },
    ));
    assert!(service.telemetry_demand().gpu_power);
    assert!(!service.telemetry_demand().gpu_metrics);
}

#[cfg(test)]
#[test]
fn concurrent_dashboard_disconnect_and_gpu_subscription_preserve_current_demand() {
    let service = LegionService::new(legion_hal::MockHardware::default());
    let handoff = std::sync::Barrier::new(2);
    let mut stale_reads = 0;
    std::thread::scope(|threads| {
        threads.spawn(|| {
            for _ in 0..128 {
                handoff.wait();
                let gpu_page = service.subscribe(true);
                handoff.wait();
                handoff.wait();
                drop(gpu_page);
            }
        });
        for _ in 0..128 {
            let dashboard = service.subscribe_telemetry(TelemetryDemand::dashboard());
            handoff.wait();
            drop(dashboard);
            handoff.wait();
            stale_reads += usize::from(service.telemetry_demand() != TelemetryDemand::full());
            handoff.wait();
        }
    });
    assert_eq!(stale_reads, 0);
    assert_eq!(service.telemetry_demand(), TelemetryDemand::default());
}

#[cfg(test)]
#[tokio::test]
async fn control_state_subscription_does_not_request_samples() {
    let service = LegionService::new(legion_hal::MockHardware::default());
    let mut control = service.control_state();
    assert_eq!(service.state.receiver_count(), 0);
    assert_eq!(
        *control.borrow(),
        (Some(PerformanceMode::Balanced), Some(false))
    );

    service.set_agent_version("test");
    assert!(!control.has_changed().unwrap());
    service
        .set_performance(PerformanceMode::Quiet)
        .await
        .unwrap();
    assert!(control.has_changed().unwrap());
    assert_eq!(
        *control.borrow_and_update(),
        (Some(PerformanceMode::Quiet), Some(false))
    );
    service.set_battery_conservation(true).await.unwrap();
    assert!(control.has_changed().unwrap());
    assert_eq!(
        *control.borrow_and_update(),
        (Some(PerformanceMode::Quiet), Some(true))
    );
    assert_eq!(service.state.receiver_count(), 0);
}

#[cfg(all(test, windows))]
mod idle_trim_tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    use super::*;

    #[tokio::test]
    async fn trims_once_when_idle_and_again_after_client_disconnects() {
        let service = LegionService::new(legion_hal::MockHardware::default());
        let trims = AtomicUsize::new(0);
        let monitor = service.monitor_memory(true, Duration::from_millis(35), |full| {
            if full {
                trims.fetch_add(1, Ordering::SeqCst);
            }
        });
        let scenario = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(trims.load(Ordering::SeqCst), 1);

            // Staying dormant must not trigger repeated trims.
            tokio::time::sleep(Duration::from_millis(90)).await;
            assert_eq!(trims.load(Ordering::SeqCst), 1);

            // Opening and closing a UI subscription schedules one fresh idle trim.
            let sub = service.subscribe(false);
            tokio::time::sleep(Duration::from_millis(60)).await;
            assert_eq!(trims.load(Ordering::SeqCst), 1);
            drop(sub);

            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(trims.load(Ordering::SeqCst), 2);
        };
        tokio::select! {
            () = monitor => unreachable!("monitor never exits"),
            () = scenario => {}
        }
    }

    #[tokio::test]
    async fn cancels_on_quick_reconnect_and_trims_once_after_game_transitions() {
        let service = LegionService::new(legion_hal::MockHardware::default());
        let trims = AtomicUsize::new(0);
        let initial = service.subscribe(false);
        let monitor = service.monitor_memory(true, Duration::from_millis(60), |full| {
            if full {
                trims.fetch_add(1, Ordering::SeqCst);
            }
        });
        let scenario = async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            drop(initial);
            tokio::time::sleep(Duration::from_millis(20)).await;
            let reconnected = service.subscribe(false);
            tokio::time::sleep(Duration::from_millis(90)).await;
            assert_eq!(trims.load(Ordering::SeqCst), 0);

            // Active game without UI/overlay trims once after settling and does not repeat.
            service.update_game_scheduler_status(GameSchedulerStatus {
                enabled: true,
                phase: GameSchedulerPhase::Active,
                ..Default::default()
            });
            drop(reconnected);
            tokio::time::sleep(Duration::from_millis(120)).await;
            assert_eq!(trims.load(Ordering::SeqCst), 1);
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(trims.load(Ordering::SeqCst), 1);

            // Returning to idle schedules one fresh post-game trim.
            service.update_game_scheduler_status(GameSchedulerStatus {
                enabled: true,
                phase: GameSchedulerPhase::Idle,
                ..Default::default()
            });
            tokio::time::sleep(Duration::from_millis(130)).await;
            assert_eq!(trims.load(Ordering::SeqCst), 2);
        };
        tokio::select! {
            () = monitor => unreachable!("monitor never exits"),
            () = scenario => {}
        }
    }

    #[tokio::test]
    async fn persistent_overlay_compacts_once_per_game_transition_with_background_sampling() {
        let service = LegionService::new(legion_hal::MockHardware::default());
        let _overlay = service.subscribe_telemetry(TelemetryDemand::default());
        service.set_background_sampling(true);
        let (trimmed, mut trims) = tokio::sync::mpsc::unbounded_channel();
        let delay = Duration::from_millis(75);
        let monitor = service.monitor_memory(true, delay, |full| trimmed.send(full).unwrap());
        let scenario = async {
            for phase in [
                GameSchedulerPhase::Idle,
                GameSchedulerPhase::Active,
                GameSchedulerPhase::Idle,
            ] {
                let start = tokio::time::Instant::now();
                service.update_game_scheduler_status(GameSchedulerStatus {
                    enabled: true,
                    phase,
                    ..Default::default()
                });
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(2), trims.recv())
                        .await
                        .unwrap(),
                    Some(false)
                );
                assert!(start.elapsed() >= delay);
                assert!(tokio::time::timeout(delay * 2, trims.recv()).await.is_err());
            }
        };
        tokio::select! {
            () = monitor => unreachable!("monitor never exits"),
            () = scenario => {}
        }
    }
}
