use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    io,
    time::Duration,
};

use legion_common::{
    AdvancedAction, ControlAction, DEFAULT_FAN_TABLE, HalError, PerformanceMode, PowerPlan,
    PowerSetting, ProfileFan, Snapshot,
    game_scheduler::{
        ActiveGameSummary, BatteryGamePolicy, DiscoveredGame, GameProfile, GameProfileSpec,
        GameSchedulerConfig, GameSchedulerPhase, GameSchedulerStatus, GameTargetMode,
        MemoryCleanupMode, TriStateAction,
    },
};
use tokio::time::Instant;

use super::session::PowerPlanChange;
use super::{
    BaselineSnapshot, GameSession, ManualOverrideEvent, PeripheralLock, SessionStore, SoftwareMode,
    config::ConfigError,
};
use crate::{ControlOrigin, LegionService};

const RETRY_DELAY: Duration = Duration::from_secs(1);

pub trait Clock {
    fn now(&self) -> Instant;
}

pub trait PowerProvider {
    /// Only confirmed AC permits performance and custom writes; None means unknown.
    fn on_ac(&self) -> Option<bool>;
}

pub trait ActionExecutor: Sync {
    fn snapshot(&self) -> Snapshot;
    fn apply(&self, action: ControlAction) -> impl Future<Output = Result<(), HalError>> + Send;
    fn apply_limits(
        &self,
        limits: Vec<PowerSetting>,
    ) -> impl Future<Output = Result<(), HalError>> + Send;
    fn clean_memory(
        &self,
        mode: MemoryCleanupMode,
        min_percent: u8,
        protected_pids: &BTreeSet<u32>,
    ) -> impl Future<Output = Result<Option<u32>, HalError>> + Send;
    /// Explicit user consent to return the performance lease to the scheduler.
    fn resume_thermal_control(&self) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }
    /// GUID of the active Windows power plan, when it can be read.
    fn power_plan(&self) -> Option<String> {
        None
    }
    fn replace_power_plan(
        &self,
        _current: &str,
        _next: &str,
    ) -> impl Future<Output = Result<bool, HalError>> + Send {
        std::future::ready(Err(HalError::Unsupported))
    }
}

impl<H: legion_hal::Hardware> ActionExecutor for LegionService<H> {
    fn snapshot(&self) -> Snapshot {
        self.snapshot()
    }

    fn power_plan(&self) -> Option<String> {
        self.active_power_plan()
    }

    async fn replace_power_plan(&self, current: &str, next: &str) -> Result<bool, HalError> {
        let _hardware = self.hardware.lock().await;
        self.replace_power_plan_guid(current, next)
    }

    async fn apply(&self, action: ControlAction) -> Result<(), HalError> {
        self.apply(ControlOrigin::GameScheduler, action)
            .await
            .map(|_| ())
    }

    async fn apply_limits(&self, limits: Vec<PowerSetting>) -> Result<(), HalError> {
        self.apply_power_preset_with_origin(ControlOrigin::GameScheduler, limits)
            .await
            .map(|_| ())
    }

    async fn clean_memory(
        &self,
        mode: MemoryCleanupMode,
        min_percent: u8,
        protected_pids: &BTreeSet<u32>,
    ) -> Result<Option<u32>, HalError> {
        #[cfg(windows)]
        {
            use legion_hal::backends::memory;
            let report = if self.snapshot().mock {
                memory::mock_cleanup(mode, min_percent)
            } else {
                memory::clean_memory(mode, min_percent, protected_pids)
                    .await
                    .map_err(|error| HalError::Backend(error.to_string()))?
            };
            if let Some(error) = report.standby_error.as_deref() {
                tracing::warn!(error, "game memory cleanup did not purge standby");
            }
            Ok(report.skipped.is_none().then_some(report.reclaimed_mb))
        }
        #[cfg(not(windows))]
        {
            let _ = (mode, min_percent, protected_pids);
            Ok(None)
        }
    }

    async fn resume_thermal_control(&self) {
        self.hardware.lock().await.1.release_user_thermal();
    }
}

pub trait PopupSink {
    fn entering(&self, game: &ActiveGameSummary, duration: Duration, power_blocked: bool);
    fn preparing(
        &self,
        game: &ActiveGameSummary,
        _spec: &GameProfileSpec,
        duration: Duration,
        power_blocked: bool,
    ) {
        self.entering(game, duration, power_blocked);
    }
    fn prepared(
        &self,
        _game: &ActiveGameSummary,
        _duration: Duration,
        _power_blocked: bool,
        _snapshot: &Snapshot,
        _reclaimed_mb: Option<u32>,
    ) {
    }
    fn restored(&self, duration: Duration);
}

/// One recognized process. Supply a full current observation set, not just additions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GameObservation {
    pub pid: u32,
    pub game: DiscoveredGame,
}

struct ActiveGame {
    pids: BTreeSet<u32>,
    summary: ActiveGameSummary,
    profile_index: Option<usize>,
    started: Instant,
}

pub struct GameScheduler<S> {
    config: GameSchedulerConfig,
    store: S,
    status: GameSchedulerStatus,
    session: Option<GameSession>,
    active: BTreeMap<String, ActiveGame>,
    primary: Option<String>,
    deadline: Option<Instant>,
    retry_at: Option<Instant>,
    suspended: bool,
    // Loaded from disk, not yet reconciled against an authoritative observation set.
    recovering: bool,
    policy_dirty: bool,
    last_ac: Option<bool>,
    last_cleanup: Option<Instant>,
    paused_explicitly: bool,
}

impl<S: SessionStore> GameScheduler<S> {
    pub fn new(config: GameSchedulerConfig, store: S) -> Result<Self, ConfigError> {
        config.validate().map_err(ConfigError::Invalid)?;
        let session = store.load()?;
        let recovering = session.is_some();
        Ok(Self {
            status: GameSchedulerStatus {
                enabled: config.enabled,
                phase: if config.enabled {
                    GameSchedulerPhase::Idle
                } else {
                    GameSchedulerPhase::Disabled
                },
                ..Default::default()
            },
            config,
            store,
            session,
            recovering,
            active: BTreeMap::new(),
            primary: None,
            deadline: None,
            retry_at: None,
            suspended: false,
            policy_dirty: false,
            last_ac: None,
            last_cleanup: None,
            paused_explicitly: false,
        })
    }

    pub fn status(&self) -> &GameSchedulerStatus {
        &self.status
    }

    pub fn config(&self) -> &GameSchedulerConfig {
        &self.config
    }

    pub fn is_suspended(&self) -> bool {
        self.suspended
    }

    pub async fn set_paused(
        &mut self,
        paused: bool,
        executor: &impl ActionExecutor,
    ) -> io::Result<()> {
        if !self.config.enabled {
            return Ok(());
        }
        if !paused {
            self.resume_automatic(executor).await?;
        }
        if self.paused_explicitly != paused {
            self.paused_explicitly = paused;
            self.policy_dirty = true;
            self.log(if paused {
                "Game scheduler paused"
            } else {
                "Game scheduler resumed"
            });
        }
        self.refresh_pause_status();
        Ok(())
    }

    fn refresh_pause_status(&mut self) {
        if !self.config.enabled {
            self.status.paused = false;
            self.status.phase = GameSchedulerPhase::Disabled;
            return;
        }
        self.status.paused =
            self.paused_explicitly || self.session.as_ref().is_some_and(|session| session.paused);
        if matches!(
            self.status.phase,
            GameSchedulerPhase::Active
                | GameSchedulerPhase::Idle
                | GameSchedulerPhase::PausedByUser
        ) {
            self.status.phase = if self.status.paused {
                GameSchedulerPhase::PausedByUser
            } else if self.session.is_some() && !self.active.is_empty() {
                GameSchedulerPhase::Active
            } else {
                GameSchedulerPhase::Idle
            };
        }
    }

    pub async fn clean_now(
        &mut self,
        mode: MemoryCleanupMode,
        protected: &BTreeSet<u32>,
        clock: &impl Clock,
        executor: &impl ActionExecutor,
    ) -> Result<(), HalError> {
        if mode == MemoryCleanupMode::Disabled
            || self.suspended
            || (!executor.snapshot().mock && protected.is_empty())
        {
            return Err(HalError::InvalidValue);
        }
        let now = clock.now();
        if self
            .last_cleanup
            .is_some_and(|last| now.saturating_duration_since(last) < Duration::from_secs(60))
        {
            self.log("Memory cleanup skipped: cooldown");
            return Ok(());
        }
        match executor.clean_memory(mode, 0, protected).await {
            Ok(Some(amount)) => {
                self.last_cleanup = Some(now);
                self.status.last_memory_reclaimed_mb = Some(amount);
                self.log(format!("Manual memory cleanup: {amount} MB"));
            }
            Ok(None) => self.log("Memory cleanup skipped"),
            Err(error) => {
                self.last_cleanup = Some(now);
                return Err(error);
            }
        }
        Ok(())
    }

    /// Next service tick for restore/retry work, independent of process detection.
    /// The caller may sleep until this instant and then reconcile with fresh observations.
    pub fn next_wakeup(&self, clock: &impl Clock) -> Option<Instant> {
        if self.suspended {
            return None;
        }
        let now = clock.now();
        let countdown_tick = self
            .deadline
            .filter(|deadline| *deadline > now)
            .map(|deadline| {
                let remaining = deadline.duration_since(now);
                let remainder = Duration::from_nanos(u64::from(remaining.subsec_nanos()));
                now + if remainder.is_zero() {
                    Duration::from_secs(1)
                } else {
                    remainder
                }
            });
        [
            countdown_tick,
            self.retry_at,
            self.deadline
                .filter(|deadline| *deadline <= now && self.retry_at.is_none()),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn replace_config(&mut self, config: GameSchedulerConfig) -> Result<(), ConfigError> {
        config.validate().map_err(ConfigError::Invalid)?;
        if self.config != config {
            if !config.enabled {
                self.paused_explicitly = false;
            }
            self.status.config_revision = self.status.config_revision.wrapping_add(1);
            self.status.enabled = config.enabled;
            self.config = config;
            self.policy_dirty = true;
            self.refresh_pause_status();
        }
        Ok(())
    }

    pub fn suspend(&mut self) {
        self.suspended = true;
        self.deadline = None;
    }

    pub fn wake(&mut self) {
        self.suspended = false;
        self.policy_dirty = true;
    }

    pub fn manual_override(&mut self, event: ManualOverrideEvent) -> io::Result<()> {
        let Some(mut session) = self.session.clone() else {
            return Ok(());
        };
        match event {
            ManualOverrideEvent::ThermalMode => {
                session.power_plan_change = None;
                session.manual_power_plan = true;
                if self.config.pause_on_manual_mode_change {
                    session.paused = true;
                    session.applied.thermal = None;
                    session.pending_thermal = None;
                    session.pending_mode_only = false;
                    session.custom_dirty = false;
                    self.status.phase = GameSchedulerPhase::PausedByUser;
                    self.log("User took control of thermal settings");
                }
            }
            ManualOverrideEvent::PeripheralLock(lock) => {
                if !session.manual_locks.contains(&lock) {
                    session.manual_locks.push(lock);
                }
                session.applied.locks.set(lock, None);
            }
        }
        // Honor the override in memory even if writing the journal fails. On recovery the
        // current-value comparison is the second line of defense against stale restores.
        self.session = Some(session);
        self.refresh_pause_status();
        self.save_session()
    }

    pub async fn resume_automatic(&mut self, executor: &impl ActionExecutor) -> io::Result<()> {
        if !self.config.enabled || self.active.is_empty() {
            return Ok(());
        }
        let Some(mut session) = self.session.clone().filter(|session| session.paused) else {
            return Ok(());
        };
        let baseline = BaselineSnapshot::capture(&executor.snapshot());
        session.baseline.thermal = baseline.thermal;
        session.baseline.inactive_custom = baseline.inactive_custom;
        session.paused = false;
        session.manual_power_plan = false;
        self.persist(session)?;
        executor.resume_thermal_control().await;
        self.refresh_pause_status();
        self.policy_dirty = true;
        Ok(())
    }

    pub async fn reconcile(
        &mut self,
        observations: &[GameObservation],
        foreground_pid: Option<u32>,
        clock: &impl Clock,
        power: &impl PowerProvider,
        executor: &impl ActionExecutor,
        popup: &impl PopupSink,
    ) -> io::Result<()> {
        if self.suspended {
            return Ok(());
        }
        let now = clock.now();
        let ac = power.on_ac() == Some(true);
        let ac_changed = self.last_ac.replace(ac) != Some(ac);
        let retry = self.retry_at.is_some_and(|time| now >= time);
        if !self.config.enabled {
            self.active.clear();
            self.primary = None;
            self.clear_status();
            self.status.phase = GameSchedulerPhase::Disabled;
            self.deadline = None;
            if self.session.is_some()
                && (self.recovering
                    || ac_changed
                    || self.policy_dirty
                    || self.retry_at.is_none()
                    || retry)
            {
                self.restore(ac, now, executor, popup, false).await?;
            }
            return Ok(());
        }
        let old_primary = self.primary.clone();
        self.observe(observations, foreground_pid, now);
        let rejoined = self.deadline.is_some();
        if let Some(primary) = &self.primary
            && (!self.paused_explicitly || self.session.is_some())
        {
            self.deadline = None;
            let game = &self.active[primary];
            let summary = game.summary.clone();
            let profile = game.profile_index.map(|index| &self.config.profiles[index]);
            let spec = profile.map_or_else(
                || self.config.default_profile.clone(),
                |profile| {
                    self.config
                        .default_profile
                        .with_override(&profile.overrides)
                },
            );
            self.status.active_profile_name = profile.map(|profile| profile.name.clone());
            let blocked = !ac
                && matches!(
                    spec.target_mode,
                    GameTargetMode::Performance | GameTargetMode::Custom(_)
                );
            self.status.power_blocked = blocked;
            let entering = self.session.is_none();
            if entering {
                self.persist(GameSession::new(BaselineSnapshot::capture(
                    &executor.snapshot(),
                )))?;
                self.status.last_memory_reclaimed_mb = None;
                self.log(format!("Game started: {}", summary.display_name));
                if self.config.popup.enabled {
                    popup.preparing(&summary, &spec, self.popup_duration(), blocked);
                }
                if spec.memory_cleanup != MemoryCleanupMode::Disabled
                    && self.last_cleanup.is_none_or(|last| {
                        now.saturating_duration_since(last) >= Duration::from_secs(60)
                    })
                {
                    let protected = self
                        .active
                        .values()
                        .flat_map(|game| game.pids.iter().copied())
                        .collect();
                    match executor
                        .clean_memory(
                            spec.memory_cleanup,
                            spec.memory_cleanup_min_percent,
                            &protected,
                        )
                        .await
                    {
                        Ok(Some(amount)) => {
                            self.last_cleanup = Some(now);
                            self.status.last_memory_reclaimed_mb = Some(amount);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            self.last_cleanup = Some(now);
                            self.log(format!("Memory cleanup incomplete: {error}"));
                        }
                    }
                }
            }
            if self.recovering
                && (self.session().applied.thermal.is_some()
                    || self.session().pending_thermal.is_some())
                && SoftwareMode::from_snapshot(&executor.snapshot()).is_some()
                && !self.owns_thermal(executor)
            {
                self.manual_override(ManualOverrideEvent::ThermalMode)?;
            }
            self.refresh_pause_status();
            self.status.phase = if self.status.paused {
                GameSchedulerPhase::PausedByUser
            } else {
                GameSchedulerPhase::Active
            };
            if entering
                || self.recovering
                || rejoined
                || self.policy_dirty
                || ac_changed
                || self.primary != old_primary
                || retry
            {
                self.retry_at = None;
                self.policy_dirty = true; // Remain dirty if journal I/O interrupts reconciliation.
                self.apply_profile(&spec, ac, now, executor).await?;
                self.policy_dirty = false;
                self.recovering = false;
            }
            if entering && self.config.popup.enabled {
                popup.prepared(
                    &summary,
                    self.popup_duration(),
                    blocked,
                    &executor.snapshot(),
                    self.status.last_memory_reclaimed_mb,
                );
            }
        } else if self.session.is_some() {
            self.clear_status();
            if self.deadline.is_none() {
                self.retry_at = None; // Stop active-profile retries once every game has exited.
            }
            let deadline = *self.deadline.get_or_insert(
                now + Duration::from_secs(u64::from(self.config.restore_delay_seconds)),
            );
            let remaining = deadline.saturating_duration_since(now);
            self.status.phase = GameSchedulerPhase::RestorePending {
                remaining_secs: remaining.as_millis().div_ceil(1000) as u32,
            };
            if self.recovering
                || (now >= deadline && (ac_changed || self.retry_at.is_none() || retry))
            {
                self.restore(ac, now, executor, popup, !self.recovering)
                    .await?;
            }
        } else {
            self.clear_status();
            self.status.phase = GameSchedulerPhase::Idle;
            self.refresh_pause_status();
        }
        Ok(())
    }

    fn observe(&mut self, observations: &[GameObservation], foreground: Option<u32>, now: Instant) {
        let mut active = BTreeMap::<String, ActiveGame>::new();
        for GameObservation { pid, game } in observations {
            if self
                .config
                .excluded_executables
                .iter()
                .any(|name| name.eq_ignore_ascii_case(&game.executable))
            {
                continue;
            }
            let profile_index = self
                .config
                .profiles
                .iter()
                .enumerate()
                .filter(|(_, p)| profile_matches(p, game))
                .min_by_key(|(_, p)| {
                    matches!(
                        p.match_target,
                        legion_common::game_scheduler::GameMatchTarget::Executable(_)
                    )
                })
                .map(|(i, _)| i);
            let key = game
                .full_path
                .as_deref()
                .unwrap_or(&game.executable)
                .replace('/', "\\")
                .to_lowercase();
            active
                .entry(key.clone())
                .or_insert_with(|| ActiveGame {
                    pids: BTreeSet::new(),
                    summary: ActiveGameSummary {
                        display_name: profile_index.map_or_else(
                            || game.display_name.clone(),
                            |i| self.config.profiles[i].name.clone(),
                        ),
                        executable: game.executable.clone(),
                        source: game.source.clone(),
                    },
                    profile_index,
                    started: self
                        .active
                        .get(&key)
                        .map_or(now, |previous| previous.started),
                })
                .pids
                .insert(*pid);
        }
        self.primary = foreground
            .and_then(|pid| {
                active
                    .iter()
                    .find(|(_, game)| game.pids.contains(&pid))
                    .map(|(key, _)| key.clone())
            })
            .or_else(|| self.primary.take().filter(|key| active.contains_key(key)))
            .or_else(|| {
                active
                    .iter()
                    .max_by_key(|(_, game)| (game.profile_index.is_some(), game.started))
                    .map(|(key, _)| key.clone())
            });
        self.status.active_games = active.values().map(|game| game.summary.clone()).collect();
        self.active = active;
    }

    async fn apply_profile(
        &mut self,
        spec: &GameProfileSpec,
        ac: bool,
        now: Instant,
        executor: &impl ActionExecutor,
    ) -> io::Result<()> {
        if !self.session().paused && !self.paused_explicitly {
            let mode = match &spec.target_mode {
                GameTargetMode::Performance if ac => {
                    Some(SoftwareMode::Standard(PerformanceMode::Performance))
                }
                GameTargetMode::Custom(_) if ac => Some(SoftwareMode::Custom),
                GameTargetMode::Balanced => Some(SoftwareMode::Standard(PerformanceMode::Balanced)),
                GameTargetMode::Performance | GameTargetMode::Custom(_) => {
                    // Even a config that disables proactive fallback cannot bypass the hardware's AC safety boundary.
                    let current = SoftwareMode::from_snapshot(&executor.snapshot());
                    let owned_restricted = self
                        .session()
                        .applied
                        .thermal
                        .as_ref()
                        .is_some_and(|target| target.mode() == current)
                        && matches!(
                            current,
                            Some(
                                SoftwareMode::Custom
                                    | SoftwareMode::Standard(PerformanceMode::Performance)
                            )
                        );
                    (owned_restricted
                        || (self.config.block_performance_on_battery
                            && spec.battery_fallback == BatteryGamePolicy::Balanced))
                        .then_some(SoftwareMode::Standard(PerformanceMode::Balanced))
                }
                GameTargetMode::KeepCurrent => None,
            };
            if let Some(mode) = mode {
                // Restore knobs before leaving Custom when AC is available. On battery, mode
                // downgrade is still safe; defer any Custom writes until confirmed AC.
                if ac && mode != SoftwareMode::Custom && self.owns_thermal(executor) {
                    self.restore_custom_knobs(now, executor).await?;
                }
                let mode_changed = SoftwareMode::from_snapshot(&executor.snapshot()) != Some(mode);
                if self.set_mode(mode, now, executor).await? {
                    match mode {
                        SoftwareMode::Custom => {
                            if let GameTargetMode::Custom(profile) = &spec.target_mode {
                                self.apply_custom(profile, now, executor).await?;
                            }
                        }
                        SoftwareMode::Standard(mode) => {
                            if mode_changed
                                && executor
                                    .snapshot()
                                    .extensions
                                    .as_ref()
                                    .and_then(|extensions| extensions.power_profiles.as_ref())
                                    .is_some_and(|profiles| profiles.link_power_plans)
                            {
                                self.set_power_plan(PowerPlan::for_mode(mode), executor)
                                    .await?;
                            }
                        }
                    }
                }
            }
        }
        // Pause freezes the profile without forfeiting the original baseline. Battery safety still applies.
        if self.paused_explicitly {
            if !ac
                && self.owns_thermal(executor)
                && matches!(
                    SoftwareMode::from_snapshot(&executor.snapshot()),
                    Some(
                        SoftwareMode::Custom | SoftwareMode::Standard(PerformanceMode::Performance)
                    )
                )
            {
                self.set_mode(
                    SoftwareMode::Standard(PerformanceMode::Balanced),
                    now,
                    executor,
                )
                .await?;
            }
            return Ok(());
        }
        for (lock, target) in [
            (PeripheralLock::Fn, spec.fn_lock),
            (PeripheralLock::Touchpad, spec.touchpad_lock),
            (PeripheralLock::WinKey, spec.win_key_lock),
        ] {
            if self.session().manual_locks.contains(&lock) {
                continue;
            }
            let target = match target {
                TriStateAction::Enable => Some(true),
                TriStateAction::Disable => Some(false),
                TriStateAction::Keep if self.session().applied.locks.get(lock).is_some() => {
                    self.session().baseline.locks().get(lock)
                }
                TriStateAction::Keep => None,
            };
            if let Some(value) = target {
                self.set_lock(lock, value, now, executor).await?;
            }
        }
        Ok(())
    }

    async fn apply_custom(
        &mut self,
        profile: &legion_common::game_scheduler::CustomThermalProfile,
        now: Instant,
        executor: &impl ActionExecutor,
    ) -> io::Result<()> {
        let snapshot = executor.snapshot();
        let Some(power) = snapshot.advanced.custom_power.as_ref() else {
            return Ok(());
        };
        // Standard-mode readings can be preset values rather than the saved Custom values.
        // Capture the actual Custom knobs after activation, before the first knob write.
        if !self.session().custom_dirty
            && self.session().baseline.mode() != Some(SoftwareMode::Custom)
        {
            let mut session = self.session().clone();
            session.baseline.inactive_custom =
                BaselineSnapshot::capture(&snapshot).custom().cloned();
            if &session != self.session() {
                self.persist(session)?;
            }
        }
        if self.session().baseline.custom().is_none() {
            return Ok(());
        }
        // The game's power profile (or the active one), resolved for the current ranges.
        let profiles = snapshot
            .extensions
            .as_ref()
            .and_then(|extensions| extensions.power_profiles.as_ref());
        let chosen =
            profiles.and_then(|profiles| profiles.resolve_id(profile.power_profile.as_deref()));
        let mut limits = Vec::new();
        for resolved in legion_common::resolve_power_profile(chosen, &power.limits) {
            if resolved.adjusted {
                self.log(format!(
                    "Adjusted out-of-range power profile value: {:?}",
                    resolved.setting.limit
                ));
            }
            let current = power
                .limits
                .iter()
                .find(|state| state.limit == resolved.setting.limit);
            if current.is_some_and(|state| state.watts != resolved.setting.watts) {
                limits.push(resolved.setting);
            }
        }
        self.set_limits(limits, now, executor).await?;
        let fan = chosen.map(|profile| profile.fan).unwrap_or_default();
        let (table, full_speed) = match fan {
            ProfileFan::FirmwareDefault => (Some(DEFAULT_FAN_TABLE), Some(false)),
            ProfileFan::FullSpeed => (
                self.session()
                    .baseline
                    .custom()
                    .and_then(|settings| settings.fan_table),
                Some(true),
            ),
            ProfileFan::Table { levels } => (Some(levels), Some(false)),
        };
        self.set_fans(table, full_speed, now, executor).await?;
        let plan = chosen.map(|profile| profile.power_plan).unwrap_or_default();
        self.set_power_plan(plan, executor).await
    }

    async fn set_power_plan(
        &mut self,
        plan: PowerPlan,
        executor: &impl ActionExecutor,
    ) -> io::Result<()> {
        let session = self.session();
        if session.manual_power_plan {
            return Ok(());
        }
        let (Some(guid), Some(current)) = (plan.guid(), executor.power_plan()) else {
            return Ok(());
        };
        if session
            .power_plan_change
            .as_ref()
            .is_some_and(|change| !change.owns(&current))
        {
            let mut session = self.session().clone();
            session.power_plan_change = None;
            session.manual_power_plan = true;
            return self.persist(session);
        }
        if current.eq_ignore_ascii_case(guid) {
            return Ok(());
        }
        let before = session.power_plan_change.clone();
        let mut change = PowerPlanChange {
            previous: before
                .as_ref()
                .map_or_else(|| current.clone(), |change| change.previous.clone()),
            applied: current.clone(),
            pending: Some(guid.into()),
        };
        let mut session = session.clone();
        session.power_plan_change = Some(change.clone());
        self.persist(session.clone())?;
        match executor.replace_power_plan(&current, guid).await {
            Ok(true) => {
                change.applied = guid.into();
                change.pending = None;
                session.power_plan_change = Some(change);
            }
            Ok(false) => {
                session.power_plan_change = None;
                session.manual_power_plan = true;
            }
            Err(error) => {
                self.log(format!("Power plan not changed: {error}"));
                if executor
                    .power_plan()
                    .is_some_and(|active| active.eq_ignore_ascii_case(&current))
                {
                    session.power_plan_change = before;
                }
            }
        }
        self.persist(session)
    }

    async fn restore_power_plan(&mut self, executor: &impl ActionExecutor) -> bool {
        let Some(change) = self.session().power_plan_change.clone() else {
            return true;
        };
        let Some(current) = executor.power_plan() else {
            return false;
        };
        if !change.owns(&current) || current.eq_ignore_ascii_case(&change.previous) {
            return true;
        }
        if let Err(error) = executor
            .replace_power_plan(&current, &change.previous)
            .await
        {
            self.log(format!("Power plan not restored: {error}"));
            return false;
        }
        true
    }

    async fn restore(
        &mut self,
        ac: bool,
        now: Instant,
        executor: &impl ActionExecutor,
        popup: &impl PopupSink,
        notify: bool,
    ) -> io::Result<()> {
        self.retry_at = None;
        // Locks can be restored even if thermal writes are deferred by battery state.
        for lock in PeripheralLock::ALL {
            if let Some(applied) = self.session().applied.locks.get(lock) {
                let current = BaselineSnapshot::capture(&executor.snapshot())
                    .locks()
                    .get(lock);
                if current == Some(applied)
                    && let Some(baseline) = self.session().baseline.locks().get(lock)
                {
                    self.set_lock(lock, baseline, now, executor).await?;
                } else if current.is_some() {
                    let mut session = self.session().clone();
                    session.applied.locks.set(lock, None);
                    self.persist(session)?;
                }
            }
        }
        if self.session().applied.thermal.is_some() || self.session().pending_thermal.is_some() {
            let baseline = self.session().baseline.clone();
            let current = BaselineSnapshot::capture(&executor.snapshot());
            if current.mode().is_some() && !self.owns_thermal(executor) {
                self.clear_thermal()?;
            } else if let Some(target) = baseline.mode() {
                let custom_pending = self.session().custom_dirty;
                let requires_ac = custom_pending
                    || matches!(
                        target,
                        SoftwareMode::Custom | SoftwareMode::Standard(PerformanceMode::Performance)
                    );
                if !ac && requires_ac {
                    // Do not leave a scheduler-owned high-power mode on battery while waiting.
                    if matches!(
                        current.mode(),
                        Some(
                            SoftwareMode::Custom
                                | SoftwareMode::Standard(PerformanceMode::Performance)
                        )
                    ) {
                        self.set_mode(
                            SoftwareMode::Standard(PerformanceMode::Balanced),
                            now,
                            executor,
                        )
                        .await?;
                    }
                    self.retry_at = Some(now + RETRY_DELAY);
                } else if current.mode().is_some() {
                    if custom_pending && self.set_mode(SoftwareMode::Custom, now, executor).await? {
                        self.restore_custom_knobs(now, executor).await?;
                    }
                    if !self.session().custom_dirty && self.set_mode(target, now, executor).await? {
                        self.clear_thermal()?;
                    }
                }
            }
        }
        if self.session().applied.is_empty()
            && self.session().pending_thermal.is_none()
            && self.restore_power_plan(executor).await
        {
            self.store.clear()?;
            self.session = None;
            self.deadline = None;
            self.retry_at = None;
            self.recovering = false;
            self.policy_dirty = false;
            self.status.phase = if self.config.enabled {
                GameSchedulerPhase::Idle
            } else {
                GameSchedulerPhase::Disabled
            };
            self.refresh_pause_status();
            self.log("Game session ended");
            if notify && self.config.popup.enabled && self.config.popup.notify_on_restore {
                popup.restored(self.popup_duration());
            }
        } else {
            self.retry_at.get_or_insert(now + RETRY_DELAY);
            self.recovering = false;
            self.policy_dirty = false;
        }
        Ok(())
    }

    async fn restore_custom_knobs(
        &mut self,
        now: Instant,
        executor: &impl ActionExecutor,
    ) -> io::Result<()> {
        if SoftwareMode::from_snapshot(&executor.snapshot()) != Some(SoftwareMode::Custom) {
            return Ok(());
        }
        if self.session().custom_dirty
            && let Some(settings) = self.session().baseline.custom().cloned()
        {
            self.set_limits(settings.limits.clone(), now, executor)
                .await?;
            self.set_fans(settings.fan_table, settings.fan_full_speed, now, executor)
                .await?;
            if BaselineSnapshot::capture(&executor.snapshot()).custom() == Some(&settings) {
                let mut session = self.session().clone();
                session.custom_dirty = false;
                self.persist(session)?;
            }
        }
        Ok(())
    }

    async fn set_mode(
        &mut self,
        mode: SoftwareMode,
        now: Instant,
        executor: &impl ActionExecutor,
    ) -> io::Result<bool> {
        let mut expected = BaselineSnapshot::capture(&executor.snapshot());
        if expected.mode() == Some(mode) {
            return Ok(true);
        }
        if expected.mode().is_none()
            || self.session().baseline.mode().is_none()
            || (mode == SoftwareMode::Custom && expected.custom().is_none())
        {
            return Ok(false);
        }
        expected.set_mode(mode);
        self.thermal_write(expected, true, executor.apply(mode.action()), now, executor)
            .await
    }

    async fn set_limits(
        &mut self,
        mut limits: Vec<PowerSetting>,
        now: Instant,
        executor: &impl ActionExecutor,
    ) -> io::Result<()> {
        let mut expected = BaselineSnapshot::capture(&executor.snapshot());
        let Some(settings) = expected.custom_mut() else {
            return Ok(());
        };
        limits.retain(|target| {
            let Some(current) = settings
                .limits
                .iter_mut()
                .find(|setting| setting.limit == target.limit && setting.watts != target.watts)
            else {
                return false;
            };
            *current = *target;
            true
        });
        if !limits.is_empty() {
            self.thermal_write(
                expected,
                false,
                executor.apply_limits(limits),
                now,
                executor,
            )
            .await?;
        }
        Ok(())
    }

    async fn set_fans(
        &mut self,
        table: Option<[u16; 10]>,
        full_speed: Option<bool>,
        now: Instant,
        executor: &impl ActionExecutor,
    ) -> io::Result<()> {
        let current = BaselineSnapshot::capture(&executor.snapshot());
        let current_table = current.custom().and_then(|settings| settings.fan_table);
        if let Some(levels) =
            table.filter(|levels| current_table.is_some() && current_table != Some(*levels))
        {
            if current
                .custom()
                .and_then(|settings| settings.fan_full_speed)
                == Some(true)
                && !self.set_fan_speed(false, now, executor).await?
            {
                return Ok(());
            }
            let mut expected = BaselineSnapshot::capture(&executor.snapshot());
            if let Some(settings) = expected.custom_mut() {
                settings.fan_table = Some(levels);
            }
            let command = if levels == DEFAULT_FAN_TABLE {
                AdvancedAction::ResetFanTable
            } else {
                AdvancedAction::FanTable { levels }
            };
            self.thermal_write(
                expected,
                false,
                executor.apply(ControlAction::Device { command }),
                now,
                executor,
            )
            .await?;
        }
        if let Some(enabled) = full_speed {
            self.set_fan_speed(enabled, now, executor).await?;
        }
        Ok(())
    }

    async fn set_fan_speed(
        &mut self,
        enabled: bool,
        now: Instant,
        executor: &impl ActionExecutor,
    ) -> io::Result<bool> {
        let mut expected = BaselineSnapshot::capture(&executor.snapshot());
        let Some(settings) = expected
            .custom_mut()
            .filter(|settings| settings.fan_full_speed.is_some())
        else {
            return Ok(false);
        };
        if settings.fan_full_speed == Some(enabled) {
            return Ok(true);
        }
        settings.fan_full_speed = Some(enabled);
        self.thermal_write(
            expected,
            false,
            executor.apply(ControlAction::Device {
                command: AdvancedAction::FanFullSpeed { enabled },
            }),
            now,
            executor,
        )
        .await
    }

    async fn thermal_write(
        &mut self,
        expected: BaselineSnapshot,
        mode_only: bool,
        action: impl Future<Output = Result<(), HalError>>,
        now: Instant,
        executor: &impl ActionExecutor,
    ) -> io::Result<bool> {
        let before = BaselineSnapshot::capture(&executor.snapshot());
        let mut session = self.session().clone();
        let was_dirty = session.custom_dirty;
        session.pending_thermal = Some(expected.clone());
        session.pending_mode_only = mode_only;
        session.custom_dirty |= !mode_only;
        self.persist(session)?;
        let result = action.await;
        let current = BaselineSnapshot::capture(&executor.snapshot());
        let confirmed = if mode_only {
            current.mode() == expected.mode()
        } else {
            current.same_thermal(&expected)
        };
        let mut session = self.session().clone();
        if confirmed {
            session.applied.thermal = Some(current);
        } else if current.same_thermal(&before) {
            session.custom_dirty = was_dirty;
        }
        session.pending_thermal = None;
        session.pending_mode_only = false;
        self.persist(session)?;
        match result {
            Err(error) => {
                self.rejected(&error, now);
                Ok(false)
            }
            Ok(()) => {
                if !confirmed {
                    self.log("Game thermal write did not produce the expected readback");
                }
                Ok(confirmed)
            }
        }
    }

    async fn set_lock(
        &mut self,
        lock: PeripheralLock,
        value: bool,
        now: Instant,
        executor: &impl ActionExecutor,
    ) -> io::Result<()> {
        let mut session = self.session().clone();
        let baseline = session.baseline.locks().get(lock);
        let Some(current) = BaselineSnapshot::capture(&executor.snapshot())
            .locks()
            .get(lock)
            .filter(|_| baseline.is_some())
        else {
            return Ok(());
        };
        if current != value {
            let previous = session.applied.locks.get(lock);
            session.applied.locks.set(lock, Some(value));
            self.persist(session.clone())?;
            let result = executor.apply(lock.action(value)).await;
            let readback = BaselineSnapshot::capture(&executor.snapshot())
                .locks()
                .get(lock);
            if readback != Some(value) {
                if readback == Some(current) {
                    session.applied.locks.set(lock, previous);
                    self.persist(session)?;
                }
                if let Err(error) = result {
                    self.rejected(&error, now);
                } else {
                    self.log("Game lock write did not produce the expected readback");
                }
                return Ok(());
            }
        }
        if baseline == Some(value) && session.applied.locks.get(lock).is_some() {
            session.applied.locks.set(lock, None);
            self.persist(session)?;
        }
        Ok(())
    }

    fn owns_thermal(&self, executor: &impl ActionExecutor) -> bool {
        let current = BaselineSnapshot::capture(&executor.snapshot());
        let session = self.session();
        session
            .applied
            .thermal
            .as_ref()
            .is_some_and(|target| match target.mode() {
                // No setting on the inactive Custom controller proves ownership of a standard mode.
                Some(SoftwareMode::Standard(_)) => current.mode() == target.mode(),
                _ => current.same_thermal(target),
            })
            || session.pending_thermal.as_ref().is_some_and(|target| {
                if session.pending_mode_only {
                    current.mode() == target.mode()
                } else {
                    current.same_thermal(target)
                }
            })
    }

    fn clear_thermal(&mut self) -> io::Result<()> {
        let mut session = self.session().clone();
        session.applied.thermal = None;
        session.pending_thermal = None;
        session.pending_mode_only = false;
        session.custom_dirty = false;
        self.persist(session)
    }

    fn session(&self) -> &GameSession {
        self.session.as_ref().expect("an active session")
    }
    fn save_session(&self) -> io::Result<()> {
        self.store.save(self.session())
    }
    fn persist(&mut self, session: GameSession) -> io::Result<()> {
        self.store.save(&session)?;
        self.session = Some(session);
        Ok(())
    }
    fn rejected(&mut self, error: &HalError, now: Instant) {
        if matches!(
            error,
            HalError::Conflict | HalError::ControlLease | HalError::RequiresAc
        ) {
            self.retry_at = Some(now + RETRY_DELAY);
        }
        self.log(format!("Game action skipped: {error}"));
    }
    fn log(&mut self, event: impl Into<String>) {
        let event = event.into();
        if self.status.recent_events.last() == Some(&event) {
            return;
        }
        if self.status.recent_events.len() == 10 {
            self.status.recent_events.remove(0);
        }
        self.status.recent_events.push(event);
    }
    fn clear_status(&mut self) {
        self.status.active_games.clear();
        self.status.active_profile_name = None;
        self.status.power_blocked = false;
    }
    fn popup_duration(&self) -> Duration {
        Duration::from_secs(u64::from(self.config.popup.duration_seconds))
    }
}

fn profile_matches(profile: &GameProfile, game: &DiscoveredGame) -> bool {
    profile.enabled
        && profile
            .match_target
            .matches(&game.executable, game.full_path.as_deref())
}
