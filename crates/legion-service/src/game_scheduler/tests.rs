use std::{
    cell::Cell,
    collections::BTreeSet,
    fs, io,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use legion_common::{
    AdvancedAction, ControlAction, Extensions, HalError, PerformanceMode, PowerLimit, PowerPlan,
    PowerSetting, ProfileChanges, ProfileFan, Snapshot, game_scheduler::*,
};
use legion_hal::MockHardware;
use tokio::time::Instant;

use super::*;
use crate::{ControlOrigin, LegionService};

struct TempFiles(PathBuf);

impl TempFiles {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "legion-g1-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempFiles {
    fn drop(&mut self) {
        for name in ["game_session.json", "game_scheduler.toml"] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

#[derive(Clone)]
struct FileJournal(PathBuf);

impl SessionStore for FileJournal {
    fn load(&self) -> io::Result<Option<GameSession>> {
        config::load_session(&self.0)
    }
    fn save(&self, session: &GameSession) -> io::Result<()> {
        config::save_session(&self.0, session)
    }
    fn clear(&self) -> io::Result<()> {
        config::clear_session(&self.0)
    }
}

struct Environment {
    time: Cell<Instant>,
    ac: Cell<Option<bool>>,
    popups: Cell<u32>,
    restores: Cell<u32>,
}

impl Clock for Environment {
    fn now(&self) -> Instant {
        self.time.get()
    }
}
impl PowerProvider for Environment {
    fn on_ac(&self) -> Option<bool> {
        self.ac.get()
    }
}
impl PopupSink for Environment {
    fn entering(&self, _: &ActiveGameSummary, _: Duration, _: bool) {
        self.popups.set(self.popups.get() + 1);
    }
    fn restored(&self, _: Duration) {
        self.restores.set(self.restores.get() + 1);
    }
}

struct Executor {
    service: LegionService<MockHardware>,
    actions: Mutex<Vec<ControlAction>>,
    cleanups: AtomicUsize,
    lock_failures: AtomicUsize,
}

impl ActionExecutor for Executor {
    fn snapshot(&self) -> Snapshot {
        self.service.snapshot()
    }
    async fn apply(&self, action: ControlAction) -> Result<(), HalError> {
        self.actions.lock().unwrap().push(action.clone());
        if matches!(
            action,
            ControlAction::Device {
                command: AdvancedAction::FnLock { .. }
            }
        ) && self.lock_failures.swap(0, Ordering::Relaxed) > 0
        {
            return Err(HalError::Conflict);
        }
        ActionExecutor::apply(&self.service, action).await
    }
    async fn apply_limits(&self, limits: Vec<PowerSetting>) -> Result<(), HalError> {
        ActionExecutor::apply_limits(&self.service, limits).await
    }
    fn power_plan(&self) -> Option<String> {
        ActionExecutor::power_plan(&self.service)
    }
    async fn replace_power_plan(&self, current: &str, next: &str) -> Result<bool, HalError> {
        ActionExecutor::replace_power_plan(&self.service, current, next).await
    }
    async fn clean_memory(
        &self,
        mode: MemoryCleanupMode,
        min_percent: u8,
        protected_pids: &BTreeSet<u32>,
    ) -> Result<Option<u32>, HalError> {
        assert!(!protected_pids.is_empty());
        if min_percent > 58 {
            return Ok(None);
        }
        assert_eq!(mode, MemoryCleanupMode::WorkingSetOnly);
        self.cleanups.fetch_add(1, Ordering::Relaxed);
        Ok(Some(42))
    }
    async fn resume_thermal_control(&self) {
        self.service.resume_thermal_control().await;
    }
}

struct TestRig {
    scheduler: GameScheduler<FileJournal>,
    env: Environment,
    executor: Executor,
    _temp: TempFiles,
    journal: FileJournal,
}

impl TestRig {
    fn new(config: GameSchedulerConfig) -> Self {
        let temp = TempFiles::new();
        let journal = FileJournal(temp.0.join("game_session.json"));
        Self {
            scheduler: GameScheduler::new(config, journal.clone()).unwrap(),
            env: Environment {
                time: Cell::new(Instant::now()),
                ac: Cell::new(Some(true)),
                popups: Cell::default(),
                restores: Cell::default(),
            },
            executor: Executor {
                service: LegionService::new(MockHardware::default()),
                actions: Mutex::default(),
                cleanups: AtomicUsize::default(),
                lock_failures: AtomicUsize::default(),
            },
            _temp: temp,
            journal,
        }
    }

    async fn tick(&mut self, games: &[GameObservation], foreground: Option<u32>) {
        self.scheduler
            .reconcile(
                games,
                foreground,
                &self.env,
                &self.env,
                &self.executor,
                &self.env,
            )
            .await
            .unwrap();
    }
    fn advance(&self, seconds: u64) {
        self.env
            .time
            .set(self.env.time.get() + Duration::from_secs(seconds));
    }
    fn mode(&self) -> Option<SoftwareMode> {
        SoftwareMode::from_snapshot(&self.executor.snapshot())
    }
    fn snapshot(&self) -> Snapshot {
        self.executor.snapshot()
    }
    fn phase(&self) -> GameSchedulerPhase {
        self.scheduler.status().phase
    }
    /// Stores PL1, the fan and the power plan in the default (active) profile.
    async fn use_profile(&self, watts: u32, fan: ProfileFan, plan: PowerPlan) {
        let service = &self.executor.service;
        service.initialize_power_profiles(None).await;
        service
            .save_power_profile(
                Some(legion_common::DEFAULT_POWER_PROFILE_ID.into()),
                legion_common::DEFAULT_POWER_PROFILE_NAME.into(),
                ProfileChanges {
                    limits: Some(vec![PowerSetting {
                        limit: PowerLimit::CpuPl1,
                        watts,
                    }]),
                    fan: Some(fan),
                    power_plan: Some(plan),
                },
            )
            .await
            .unwrap();
    }
    async fn exit(&mut self) {
        self.tick(&[], None).await;
        self.advance(8);
        self.tick(&[], None).await;
    }
}

fn config() -> GameSchedulerConfig {
    GameSchedulerConfig {
        enabled: true,
        default_profile: GameProfileSpec {
            target_mode: GameTargetMode::Performance,
            fn_lock: TriStateAction::Enable,
            touchpad_lock: TriStateAction::Enable,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn game(pid: u32, name: &str) -> GameObservation {
    GameObservation {
        pid,
        game: DiscoveredGame {
            display_name: name.to_owned(),
            executable: format!("{name}.exe"),
            full_path: None,
            source: GameSource::GameConfigStore,
        },
    }
}

fn profiled(name: &str, mode: GameTargetMode) -> GameProfile {
    GameProfile {
        id: name.to_owned(),
        name: name.to_owned(),
        enabled: true,
        match_target: GameMatchTarget::Executable(format!("{name}.exe")),
        overrides: GameProfileOverride {
            target_mode: Some(mode),
            ..Default::default()
        },
    }
}

const BALANCED: Option<SoftwareMode> = Some(SoftwareMode::Standard(PerformanceMode::Balanced));
const PERFORMANCE: Option<SoftwareMode> =
    Some(SoftwareMode::Standard(PerformanceMode::Performance));
const CURVE: [u16; 10] = [2, 3, 4, 5, 6, 7, 8, 9, 10, 10];

#[tokio::test]
async fn single_game_applies_once_and_restores_after_delay() {
    let mut rig = TestRig::new(config());
    let baseline = rig.snapshot();
    rig.tick(&[game(1, "a")], None).await;
    assert_eq!(rig.phase(), GameSchedulerPhase::Active);
    assert_eq!(rig.mode(), PERFORMANCE);
    assert_eq!(rig.snapshot().advanced.fn_lock, Some(true));
    assert_eq!(rig.env.popups.get(), 1);
    assert_eq!(rig.scheduler.status().last_memory_reclaimed_mb, Some(42));
    assert_eq!(rig.executor.cleanups.load(Ordering::Relaxed), 1);
    assert!(rig.journal.0.exists());
    rig.tick(&[], None).await;
    assert_eq!(
        rig.phase(),
        GameSchedulerPhase::RestorePending { remaining_secs: 8 }
    );
    rig.advance(7);
    rig.tick(&[], None).await;
    assert_eq!(rig.mode(), PERFORMANCE);
    rig.advance(1);
    rig.tick(&[], None).await;
    assert_eq!(rig.snapshot(), baseline);
    assert_eq!(rig.phase(), GameSchedulerPhase::Idle);
    assert_eq!(rig.env.restores.get(), 1);
    assert!(!rig.journal.0.exists());
}

#[tokio::test]
async fn custom_baseline_restores_limits_curve_and_full_speed() {
    let mut config = config();
    config.default_profile.target_mode = GameTargetMode::Custom(CustomThermalProfile {
        power_profile: None,
    });
    let mut rig = TestRig::new(config);
    rig.use_profile(55, ProfileFan::FirmwareDefault, PowerPlan::Quiet)
        .await;
    let balanced = PowerPlan::Balanced.guid().unwrap();
    rig.executor
        .service
        .link_power_plan(PerformanceMode::Balanced);
    for action in [
        AdvancedAction::ActivateCustomMode,
        AdvancedAction::FanTable { levels: CURVE },
        AdvancedAction::FanFullSpeed { enabled: true },
    ] {
        ActionExecutor::apply(
            &rig.executor.service,
            ControlAction::Device { command: action },
        )
        .await
        .unwrap();
    }
    let baseline = rig.snapshot();
    rig.tick(&[game(1, "a")], None).await;
    let in_game = rig.snapshot().advanced.custom_power.unwrap();
    assert_eq!(in_game.limits[0].watts, 55);
    assert_eq!(in_game.fan_table, Some(legion_common::DEFAULT_FAN_TABLE));
    assert_eq!(in_game.fan_full_speed, Some(false));
    assert_eq!(
        rig.executor.power_plan().as_deref(),
        PowerPlan::Quiet.guid(),
        "the game profile selects its plan"
    );
    rig.exit().await;
    assert_eq!(rig.snapshot(), baseline);
    assert_eq!(
        rig.executor.power_plan().as_deref(),
        Some(balanced),
        "the plan from before the game is restored"
    );
}

#[tokio::test]
async fn custom_changes_on_battery_exit_are_deferred_until_ac() {
    let mut config = config();
    config.default_profile.target_mode = GameTargetMode::Custom(CustomThermalProfile {
        // A missing id follows the active profile.
        power_profile: Some("deleted".into()),
    });
    let mut rig = TestRig::new(config);
    rig.use_profile(55, ProfileFan::Table { levels: CURVE }, PowerPlan::Keep)
        .await;
    let baseline = rig.snapshot();
    rig.tick(&[game(1, "a")], None).await;
    assert_eq!(rig.mode(), Some(SoftwareMode::Custom));
    rig.env.ac.set(Some(false));
    rig.tick(&[game(1, "a")], None).await;
    assert_eq!(rig.mode(), BALANCED);
    rig.exit().await;
    assert!(rig.journal.0.exists());
    assert_eq!(rig.snapshot().advanced.fn_lock, baseline.advanced.fn_lock);
    rig.env.ac.set(Some(true));
    rig.tick(&[], None).await;
    assert_eq!(rig.snapshot(), baseline);
    assert!(!rig.journal.0.exists());
}

#[tokio::test]
async fn manual_mode_and_its_linked_plan_survive_custom_game_exit() {
    let mut config = config();
    config.default_profile.target_mode = GameTargetMode::Custom(CustomThermalProfile::default());
    let mut rig = TestRig::new(config);
    rig.use_profile(55, ProfileFan::FirmwareDefault, PowerPlan::Performance)
        .await;
    rig.executor
        .service
        .link_power_plan(PerformanceMode::Balanced);
    let mut events = rig.executor.service.game_manual_overrides();
    rig.tick(&[game(1, "a")], None).await;
    assert_eq!(
        rig.executor.power_plan().as_deref(),
        PowerPlan::Performance.guid()
    );

    rig.executor
        .service
        .set_performance(PerformanceMode::Quiet)
        .await
        .unwrap();
    rig.scheduler
        .manual_override(events.try_recv().unwrap())
        .unwrap();
    rig.exit().await;

    assert_eq!(
        rig.mode(),
        Some(SoftwareMode::Standard(PerformanceMode::Quiet))
    );
    assert_eq!(
        rig.executor.power_plan().as_deref(),
        PowerPlan::Quiet.guid()
    );
    assert!(!rig.journal.0.exists());
}

#[tokio::test]
async fn a_windows_plan_change_survives_game_cleanup_even_after_restart() {
    let config = config();
    let mut rig = TestRig::new(config.clone());
    rig.use_profile(55, ProfileFan::FirmwareDefault, PowerPlan::Keep)
        .await;
    let before = rig.mode();
    rig.tick(&[game(1, "a")], None).await;
    let started = PowerPlan::Performance.guid().unwrap();
    let manual = PowerPlan::Quiet.guid().unwrap();
    assert_eq!(rig.executor.power_plan().as_deref(), Some(started));
    assert!(
        rig.executor
            .replace_power_plan(started, manual)
            .await
            .unwrap()
    );

    rig.scheduler = GameScheduler::new(config, rig.journal.clone()).unwrap();
    rig.tick(&[], None).await;

    assert_eq!(rig.mode(), before);
    assert_eq!(rig.executor.power_plan().as_deref(), Some(manual));
    assert!(!rig.journal.0.exists());
}

#[tokio::test]
async fn overlapping_games_and_multiple_pids_share_one_session() {
    let mut rig = TestRig::new(config());
    rig.tick(&[game(1, "a"), game(2, "a")], None).await;
    assert_eq!(rig.scheduler.status().active_games.len(), 1);
    rig.tick(&[game(2, "a"), game(3, "b")], None).await;
    assert_eq!(rig.scheduler.status().active_games.len(), 2);
    rig.tick(&[game(3, "b")], None).await;
    assert_eq!(rig.mode(), PERFORMANCE);
    assert_eq!(rig.phase(), GameSchedulerPhase::Active);
    rig.exit().await;
    assert_eq!(rig.mode(), BALANCED);
    assert_eq!(rig.executor.cleanups.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn foreground_switch_updates_profile_and_alt_tab_keeps_primary() {
    let mut config = config();
    config.profiles = vec![
        profiled("a", GameTargetMode::Performance),
        profiled("b", GameTargetMode::Balanced),
    ];
    let mut rig = TestRig::new(config);
    let games = [game(1, "a"), game(2, "b")];
    rig.tick(&games, Some(1)).await;
    assert_eq!(rig.mode(), PERFORMANCE);
    rig.tick(&games, Some(2)).await;
    assert_eq!(rig.mode(), BALANCED);
    assert_eq!(
        rig.scheduler.status().active_profile_name.as_deref(),
        Some("b")
    );
    rig.tick(&games, Some(99)).await;
    assert_eq!(
        rig.scheduler.status().active_profile_name.as_deref(),
        Some("b")
    );
    assert_eq!(rig.env.popups.get(), 1);
}

#[tokio::test]
async fn restart_during_countdown_cancels_restore_without_reapplying() {
    let mut rig = TestRig::new(config());
    rig.tick(&[game(1, "a")], None).await;
    let count = rig.executor.actions.lock().unwrap().len();
    rig.tick(&[], None).await;
    rig.advance(7);
    rig.tick(&[game(2, "a")], None).await;
    rig.advance(1);
    rig.tick(&[game(2, "a")], None).await;
    assert_eq!(rig.phase(), GameSchedulerPhase::Active);
    assert_eq!(rig.mode(), PERFORMANCE);
    assert_eq!(rig.executor.actions.lock().unwrap().len(), count);
    assert_eq!(rig.env.popups.get(), 1);
}

#[tokio::test]
async fn battery_or_unknown_blocks_performance_but_not_peripheral_locks() {
    for power in [Some(false), None] {
        let mut rig = TestRig::new(config());
        rig.env.ac.set(power);
        rig.tick(&[game(1, "a")], None).await;
        assert_eq!(rig.mode(), BALANCED);
        assert!(rig.scheduler.status().power_blocked);
        assert_eq!(rig.snapshot().advanced.fn_lock, Some(true));
        assert_eq!(rig.snapshot().advanced.touchpad_lock, Some(true));
        assert!(
            rig.executor
                .actions
                .lock()
                .unwrap()
                .iter()
                .all(|action| !matches!(action, ControlAction::Performance { .. }))
        );
    }
}

#[tokio::test]
async fn unplug_downgrades_and_replug_reapplies_without_cleanup() {
    let mut rig = TestRig::new(config());
    let games = [game(1, "a")];
    rig.tick(&games, None).await;
    rig.env.ac.set(Some(false));
    rig.tick(&games, None).await;
    assert_eq!(rig.mode(), BALANCED);
    assert!(rig.scheduler.status().power_blocked);
    rig.env.ac.set(Some(true));
    rig.tick(&games, None).await;
    assert_eq!(rig.mode(), PERFORMANCE);
    assert!(!rig.scheduler.status().power_blocked);
    assert_eq!(rig.executor.cleanups.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn manual_mode_and_lock_overrides_survive_exit() {
    let mut rig = TestRig::new(config());
    let mut events = rig.executor.service.game_manual_overrides();
    rig.tick(&[game(1, "a")], None).await;
    assert!(events.try_recv().is_err());
    rig.executor
        .service
        .set_performance(PerformanceMode::Quiet)
        .await
        .unwrap();
    rig.scheduler
        .manual_override(events.try_recv().unwrap())
        .unwrap();
    // Same-value user write still transfers ownership of this lock.
    rig.executor
        .service
        .apply_advanced(AdvancedAction::FnLock { enabled: true })
        .await
        .unwrap();
    rig.scheduler
        .manual_override(events.try_recv().unwrap())
        .unwrap();
    assert_eq!(rig.phase(), GameSchedulerPhase::PausedByUser);
    assert!(rig.journal.load().unwrap().unwrap().paused);
    rig.exit().await;
    assert_eq!(
        rig.mode(),
        Some(SoftwareMode::Standard(PerformanceMode::Quiet))
    );
    assert_eq!(rig.snapshot().advanced.fn_lock, Some(true));
    assert_eq!(rig.snapshot().advanced.touchpad_lock, Some(false));
    assert_eq!(rig.phase(), GameSchedulerPhase::Idle);
}

#[tokio::test]
async fn explicit_resume_takes_a_new_thermal_baseline() {
    let mut rig = TestRig::new(config());
    let games = [game(1, "a")];
    rig.tick(&games, None).await;
    rig.executor
        .service
        .set_performance(PerformanceMode::Quiet)
        .await
        .unwrap();
    rig.scheduler
        .manual_override(ManualOverrideEvent::ThermalMode)
        .unwrap();
    rig.scheduler.resume_automatic(&rig.executor).await.unwrap();
    rig.tick(&games, None).await;
    assert_eq!(rig.phase(), GameSchedulerPhase::Active);
    assert_eq!(rig.mode(), PERFORMANCE);
    rig.exit().await;
    assert_eq!(
        rig.mode(),
        Some(SoftwareMode::Standard(PerformanceMode::Quiet))
    );
}

#[tokio::test]
async fn restart_restores_committed_session_on_first_empty_observation() {
    let config = config();
    let mut rig = TestRig::new(config.clone());
    let baseline = rig.snapshot();
    rig.tick(&[game(1, "a")], None).await;
    rig.scheduler = GameScheduler::new(config, rig.journal.clone()).unwrap();
    rig.tick(&[], None).await;
    assert_eq!(rig.snapshot(), baseline);
    assert_eq!(rig.phase(), GameSchedulerPhase::Idle);
    assert!(!rig.journal.0.exists());
}

#[tokio::test]
async fn restart_uses_verified_write_ahead_target_and_keeps_external_changes() {
    for external in [false, true] {
        let mut rig = TestRig::new(config());
        let baseline = BaselineSnapshot::capture(&rig.snapshot());
        let mut pending = baseline.clone();
        pending.set_mode(PERFORMANCE.unwrap());
        let mut session = GameSession::new(baseline);
        session.pending_thermal = Some(pending);
        rig.journal.save(&session).unwrap();
        let mode = if external {
            PerformanceMode::Quiet
        } else {
            PerformanceMode::Performance
        };
        ActionExecutor::apply(&rig.executor.service, ControlAction::Performance { mode })
            .await
            .unwrap();
        rig.scheduler = GameScheduler::new(config(), rig.journal.clone()).unwrap();
        rig.tick(&[], None).await;
        assert_eq!(
            rig.mode(),
            if external {
                Some(SoftwareMode::Standard(PerformanceMode::Quiet))
            } else {
                BALANCED
            }
        );
        assert!(!rig.journal.0.exists());
    }
}

#[tokio::test]
async fn conflict_retries_without_repeating_enter_effects() {
    let mut rig = TestRig::new(config());
    rig.executor.lock_failures.store(1, Ordering::Relaxed);
    let games = [game(1, "a")];
    rig.tick(&games, None).await;
    assert_eq!(rig.snapshot().advanced.fn_lock, Some(false));
    rig.advance(1);
    rig.tick(&games, None).await;
    assert_eq!(rig.snapshot().advanced.fn_lock, Some(true));
    assert_eq!(rig.env.popups.get(), 1);
    assert_eq!(rig.executor.cleanups.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn suspend_cancels_countdown_and_wake_reconciles() {
    let mut rig = TestRig::new(config());
    rig.tick(&[game(1, "a")], None).await;
    rig.tick(&[], None).await;
    rig.scheduler.suspend();
    rig.advance(100);
    rig.tick(&[], None).await;
    assert_eq!(rig.mode(), PERFORMANCE);
    rig.scheduler.wake();
    rig.exit().await;
    assert_eq!(rig.mode(), BALANCED);
}

#[test]
fn config_round_trips_flat_toml_and_rejects_invalid_updates() {
    let temp = TempFiles::new();
    let path = temp.0.join("game_scheduler.toml");
    assert!(!config::load_config(&path).unwrap().enabled);
    let input = r#"
        enabled = true
        [[profiles]]
        id = "test"
        name = "Game"
        match_target = { type = "full_path", value = 'C:\Games\test.exe' }
        target_mode = { kind = "custom", power_limits = [{ limit = "cpu_pl1", watts = 55 }], fan_strategy = { type = "table", levels = [2,3,4,5,6,7,8,9,10,10] } }
        fn_lock = "enable"
    "#;
    fs::write(&path, input).unwrap();
    let mut config = config::load_config(&path).unwrap();
    assert!(
        config.profiles[0]
            .match_target
            .matches("test.exe", Some("c:/games/TEST.exe"))
    );
    config.restore_delay_seconds = 120;
    config::save_config(&path, &config).unwrap();
    assert_eq!(config::load_config(&path).unwrap(), config);
    let saved = fs::read(&path).unwrap();
    config.restore_delay_seconds = 121;
    assert!(config::save_config(&path, &config).is_err());
    config.restore_delay_seconds = 0;
    config.profiles[0].match_target = GameMatchTarget::FullPath(r"C:\Games\..\test.exe".into());
    assert!(config::save_config(&path, &config).is_err());
    assert_eq!(fs::read(&path).unwrap(), saved);
    fs::write(&path, vec![b' '; 128 * 1024 + 1]).unwrap();
    assert!(config::load_config(&path).is_err());
    assert!(config::load_config(&temp.0).is_err());
}

#[test]
fn old_extensions_without_game_status_still_deserialize_and_reserialize() {
    let extensions: Extensions =
        serde_json::from_str(r#"{"automation":[],"plugins":null,"plugin_log":[]}"#).unwrap();
    assert_eq!(extensions.game_scheduler, None);
    assert!(
        serde_json::to_value(&extensions)
            .unwrap()
            .get("game_scheduler")
            .is_none()
    );
}

#[tokio::test]
async fn plugin_permissions_and_higher_priority_user_lease_still_apply() {
    let service = LegionService::new(MockHardware::default());
    let action = PeripheralLock::Fn.action(true);
    assert!(matches!(
        service
            .apply(ControlOrigin::Plugin("plugin".into()), action.clone())
            .await,
        Err(HalError::Unsupported)
    ));
    let restart = ControlAction::Device {
        command: AdvancedAction::RestartDiscreteGpu,
    };
    for origin in [
        ControlOrigin::GameScheduler,
        ControlOrigin::Plugin("plugin".into()),
    ] {
        assert!(matches!(
            service.apply(origin, restart.clone()).await,
            Err(HalError::Unsupported)
        ));
    }
    service
        .apply(ControlOrigin::GameScheduler, action)
        .await
        .unwrap();
    service
        .apply(ControlOrigin::User, PeripheralLock::Fn.action(false))
        .await
        .unwrap();
    assert!(matches!(
        service
            .apply(
                ControlOrigin::GameScheduler,
                PeripheralLock::Fn.action(true)
            )
            .await,
        Err(HalError::ControlLease)
    ));
    // The Fn lease must not block unrelated locks.
    service
        .apply(
            ControlOrigin::GameScheduler,
            PeripheralLock::Touchpad.action(true),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn software_thermal_echo_is_ignored_but_physical_or_expired_change_is_not() {
    let service = LegionService::new(MockHardware::default());
    let before = service.snapshot();
    service
        .apply(ControlOrigin::GameScheduler, SoftwareMode::Custom.action())
        .await
        .unwrap();
    assert!(!service.is_external_thermal_change(&before, &service.snapshot(), Instant::now()));
    let in_custom = service.snapshot();
    service
        .apply(ControlOrigin::GameScheduler, PERFORMANCE.unwrap().action())
        .await
        .unwrap();
    let after = service.snapshot();
    assert!(service.is_external_thermal_change(
        &in_custom,
        &after,
        Instant::now() + Duration::from_millis(1500)
    ));
    service.record_software_mode(&SoftwareMode::Custom.action());
    assert!(service.is_external_thermal_change(&in_custom, &after, Instant::now()));
}

#[tokio::test]
async fn countdown_reports_ticks_and_disable_restores_immediately() {
    let mut rig = TestRig::new(config());
    rig.tick(&[game(1, "a")], None).await;
    rig.tick(&[], None).await;
    assert_eq!(
        rig.scheduler.next_wakeup(&rig.env),
        Some(rig.env.now() + Duration::from_secs(1))
    );
    rig.advance(1);
    rig.tick(&[], None).await;
    assert_eq!(
        rig.phase(),
        GameSchedulerPhase::RestorePending { remaining_secs: 7 }
    );
    rig.scheduler
        .replace_config(GameSchedulerConfig::default())
        .unwrap();
    rig.tick(&[], None).await;
    assert_eq!(rig.mode(), BALANCED);
    assert_eq!(rig.phase(), GameSchedulerPhase::Disabled);
    assert_eq!(rig.scheduler.next_wakeup(&rig.env), None);
    assert!(!rig.journal.0.exists());
}

#[tokio::test]
async fn service_status_survives_subsequent_hardware_publications() {
    let service = LegionService::new(MockHardware::default());
    let status = GameSchedulerStatus {
        enabled: true,
        phase: GameSchedulerPhase::Active,
        ..Default::default()
    };
    service.update_game_scheduler_status(status.clone());
    service
        .set_performance(PerformanceMode::Quiet)
        .await
        .unwrap();
    assert_eq!(
        service.snapshot().extensions.unwrap().game_scheduler,
        Some(status)
    );
}

#[tokio::test]
async fn memory_cleans_once_per_session_with_a_global_cooldown() {
    let mut rig = TestRig::new(config());
    rig.tick(&[game(1, "a"), game(2, "b")], None).await;
    assert_eq!(rig.executor.cleanups.load(Ordering::Relaxed), 1);
    rig.exit().await;
    rig.tick(&[game(3, "c")], None).await;
    assert_eq!(rig.executor.cleanups.load(Ordering::Relaxed), 1);
    assert_eq!(rig.scheduler.status().last_memory_reclaimed_mb, None);
    rig.exit().await;
    rig.advance(44);
    rig.tick(&[game(4, "d")], None).await;
    assert_eq!(rig.executor.cleanups.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn memory_threshold_is_delegated_to_the_executor() {
    let mut config = config();
    config.default_profile.memory_cleanup_min_percent = 90;
    let mut rig = TestRig::new(config);
    rig.tick(&[game(1, "a")], None).await;
    assert_eq!(rig.executor.cleanups.load(Ordering::Relaxed), 0);
    assert_eq!(rig.scheduler.status().last_memory_reclaimed_mb, None);
    assert_eq!(rig.mode(), PERFORMANCE);
}

#[tokio::test]
async fn explicit_pause_blocks_new_profiles_without_losing_the_active_baseline() {
    let mut rig = TestRig::new(config());
    let match_game = game(99, "pause");
    let baseline = rig.mode();
    rig.scheduler.set_paused(true, &rig.executor).await.unwrap();
    rig.tick(std::slice::from_ref(&match_game), None).await;
    assert_eq!(rig.phase(), GameSchedulerPhase::PausedByUser);
    assert_eq!(rig.mode(), baseline);
    assert!(rig.scheduler.status().paused);
    assert!(rig.journal.load().unwrap().is_none());
    rig.scheduler
        .set_paused(false, &rig.executor)
        .await
        .unwrap();
    rig.tick(std::slice::from_ref(&match_game), None).await;
    assert_eq!(rig.phase(), GameSchedulerPhase::Active);
    assert_eq!(
        rig.mode(),
        Some(SoftwareMode::Standard(PerformanceMode::Performance))
    );
    rig.scheduler.set_paused(true, &rig.executor).await.unwrap();
    rig.env.ac.set(Some(false));
    rig.tick(std::slice::from_ref(&match_game), None).await;
    assert_eq!(
        rig.mode(),
        Some(SoftwareMode::Standard(PerformanceMode::Balanced))
    );
    rig.env.ac.set(Some(true));
    rig.tick(&[match_game], None).await;
    assert_eq!(
        rig.mode(),
        Some(SoftwareMode::Standard(PerformanceMode::Balanced))
    );
    rig.exit().await;
    assert_eq!(rig.mode(), baseline);
    assert!(rig.scheduler.status().paused);
    assert!(rig.journal.load().unwrap().is_none());
}
