use super::*;
use legion_common::plugin_discovery::{Candidate, DiscoveryReview, ReviewCandidate};
use legion_hal::MockHardware;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

struct IsolatedFiles(PathBuf);

impl IsolatedFiles {
    fn new() -> Self {
        Self::in_dir(&std::env::temp_dir())
    }

    fn in_dir(base: &std::path::Path) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = base.join(format!(
                "legion-wpg4-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create isolated scheduler config directory: {error}"),
            }
        }
    }
}

impl Drop for IsolatedFiles {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn candidate(game: DiscoveredGame) -> Candidate {
    Candidate {
        game,
        plugin_id: None,
        platform_id: None,
        additional_sources: Vec::new(),
    }
}

fn review(game: DiscoveredGame) -> ReviewCandidate {
    ReviewCandidate {
        candidate: candidate(game),
        reason: DiscoveryReview::UnverifiedGame,
    }
}

#[test]
fn periodic_sources_keep_independent_intervals_and_share_the_post_game_delay() {
    let start = Instant::now();
    let mut schedule = DiscoverySchedule::new(start);
    assert_eq!(schedule.take_due(start, Some(1)), (true, Some(1)));

    let library_due = start + Duration::from_secs(120);
    assert_eq!(schedule.deadline(start, Some(1)), library_due);
    assert_eq!(schedule.take_due(library_due, Some(1)), (true, None));

    let plugin_due = start + Duration::from_secs(180);
    assert_eq!(schedule.deadline(library_due, Some(1)), plugin_due);
    assert_eq!(schedule.take_due(plugin_due, Some(1)), (false, Some(1)));

    let game_exit = start + Duration::from_secs(360);
    schedule.resume_after = game_exit + POST_GAME_SCAN_DELAY;
    assert_eq!(schedule.deadline(game_exit, Some(2)), schedule.resume_after);
    assert_eq!(schedule.take_due(game_exit, Some(2)), (false, None));
    assert_eq!(
        schedule.take_due(schedule.resume_after, Some(2)),
        (true, Some(2))
    );
}

#[tokio::test]
async fn periodic_scan_does_not_save_a_candidate_held_for_review() {
    let dir = IsolatedFiles::new();
    let settings = InteractiveGameFiles::isolated_mock(dir.0.clone());
    let service = Arc::new(LegionService::new(MockHardware::default()));
    let (mut runtime, _) =
        Runtime::initialize(service, settings.clone(), None, true, MockPower::Ac)
            .await
            .unwrap();
    let mut pending = mock_game();
    pending.executable = "unknown.exe".into();
    pending.full_path = Some(r"D:\Library\Example\unknown.exe".into());
    let windows = ScanResult {
        candidates: vec![candidate(mock_game())],
        review: vec![review(pending)],
        ..Default::default()
    };
    runtime
        .apply_periodic_scan(PeriodicScan {
            epoch: runtime.power_epoch,
            registry_generation: None,
            windows: Some(Ok(windows)),
            plugins: None,
        })
        .await;
    let config = settings.load_config().unwrap();
    assert_eq!(config.profiles.len(), 1);
    assert!(
        config.profiles[0]
            .match_target
            .matches("legion-mock-game.exe", None)
    );
}

#[tokio::test]
async fn periodic_scan_reuses_exclusions_until_the_plugin_generation_changes() {
    let dir = IsolatedFiles::new();
    let settings = InteractiveGameFiles::isolated_mock(dir.0.clone());
    let service = Arc::new(LegionService::new(MockHardware::default()));
    let registry = Arc::new(Registry::new(true, Some(dir.0.clone())));
    let generation = registry.generation();
    let (mut runtime, _) = Runtime::initialize(
        service,
        settings.clone(),
        Some(registry.clone()),
        true,
        MockPower::Ac,
    )
    .await
    .unwrap();
    let mut windows = mock_game();
    windows.display_name = "Windows game".into();
    windows.executable = "unknown.exe".into();
    windows.full_path = Some(r"D:\Library\Tools\unknown.exe".into());
    runtime
        .apply_periodic_scan(PeriodicScan {
            epoch: runtime.power_epoch,
            registry_generation: Some(generation),
            windows: None,
            plugins: Some(ScanResult {
                excluded_paths: vec![r"d:\library\tools".into()],
                ..Default::default()
            }),
        })
        .await;
    runtime
        .apply_periodic_scan(PeriodicScan {
            epoch: runtime.power_epoch,
            registry_generation: Some(generation),
            windows: Some(Ok(ScanResult {
                candidates: vec![candidate(windows), candidate(mock_game())],
                ..Default::default()
            })),
            plugins: None,
        })
        .await;
    let config = settings.load_config().unwrap();
    assert_eq!(config.profiles.len(), 1);
    assert_eq!(config.profiles[0].name, mock_game().display_name);
    assert_eq!(runtime.catalog.len(), 1);

    registry.allow_unsigned(true).unwrap();
    assert_ne!(registry.generation(), generation);
    let mut stale = mock_game();
    stale.display_name = "Old plugin report".into();
    stale.executable = "stale.exe".into();
    runtime
        .apply_periodic_scan(PeriodicScan {
            epoch: runtime.power_epoch,
            registry_generation: Some(generation),
            windows: None,
            plugins: Some(ScanResult {
                candidates: vec![candidate(stale)],
                ..Default::default()
            }),
        })
        .await;
    assert_eq!(settings.load_config().unwrap(), config);

    runtime
        .apply_periodic_scan(PeriodicScan {
            epoch: runtime.power_epoch,
            registry_generation: Some(registry.generation()),
            windows: None,
            plugins: Some(ScanResult::default()),
        })
        .await;
    let config = settings.load_config().unwrap();
    assert_eq!(config.profiles.len(), 2);
    assert!(
        config
            .profiles
            .iter()
            .any(|profile| profile.name == "Windows game")
    );
    assert_eq!(runtime.catalog.len(), 2);
}

#[tokio::test]
async fn plugin_only_scan_upgrades_a_cached_windows_review() {
    let dir = IsolatedFiles::new();
    let settings = InteractiveGameFiles::isolated_mock(dir.0.clone());
    let service = Arc::new(LegionService::new(MockHardware::default()));
    let registry = Arc::new(Registry::new(true, Some(dir.0.clone())));
    let generation = registry.generation();
    let (mut runtime, _) = Runtime::initialize(
        service,
        settings.clone(),
        Some(registry),
        true,
        MockPower::Ac,
    )
    .await
    .unwrap();
    let mut pending = mock_game();
    pending.display_name = "Windows title".into();
    pending.executable = "game.exe".into();
    pending.full_path = Some(r"D:\Library\Game.exe".into());
    let mut confirmed = pending.clone();
    confirmed.display_name = "Plugin title".into();
    confirmed.full_path = Some("d:/library/GAME.EXE".into());
    confirmed.source = GameSource::plugin("test-scanner", "manifest", "Manifest");
    runtime
        .apply_periodic_scan(PeriodicScan {
            epoch: runtime.power_epoch,
            registry_generation: Some(generation),
            windows: Some(Ok(ScanResult {
                review: vec![review(pending)],
                ..Default::default()
            })),
            plugins: None,
        })
        .await;
    assert!(settings.load_config().unwrap().profiles.is_empty());
    assert!(runtime.catalog.is_empty());

    runtime
        .apply_periodic_scan(PeriodicScan {
            epoch: runtime.power_epoch,
            registry_generation: Some(generation),
            windows: None,
            plugins: Some(ScanResult {
                candidates: vec![candidate(confirmed)],
                ..Default::default()
            }),
        })
        .await;
    let config = settings.load_config().unwrap();
    assert_eq!(config.profiles.len(), 1);
    assert_eq!(config.profiles[0].name, "Plugin title");
    assert_eq!(runtime.catalog.len(), 1);
}

#[tokio::test]
async fn in_flight_discovery_results_do_not_touch_the_library_during_a_game_or_grace_period() {
    use legion_service::game_scheduler::GameObservation;

    struct TestClock(Instant);
    impl Clock for TestClock {
        fn now(&self) -> Instant {
            self.0
        }
    }

    let dir = IsolatedFiles::new();
    let settings = InteractiveGameFiles::isolated_mock(dir.0.clone());
    let initial = GameSchedulerConfig {
        enabled: true,
        ..Default::default()
    };
    settings.save_config(&initial).unwrap();
    let service = Arc::new(LegionService::new(MockHardware::default()));
    let (mut runtime, _) =
        Runtime::initialize(service, settings.clone(), None, true, MockPower::Ac)
            .await
            .unwrap();
    let epoch = runtime.power_epoch;
    let start = Instant::now();
    let game = [GameObservation {
        pid: 42,
        game: mock_game(),
    }];
    let mut discovered = mock_game();
    discovered.executable = "discovered.exe".into();
    let scan = || PeriodicScan {
        epoch,
        registry_generation: None,
        windows: Some(Ok(ScanResult {
            candidates: vec![candidate(discovered.clone())],
            ..Default::default()
        })),
        plugins: None,
    };

    for (observations, at, phase) in [
        (game.as_slice(), start, GameSchedulerPhase::Active),
        (
            &[],
            start + Duration::from_secs(1),
            GameSchedulerPhase::RestorePending { remaining_secs: 8 },
        ),
        (
            &[],
            start + Duration::from_secs(10),
            GameSchedulerPhase::Idle,
        ),
    ] {
        runtime
            .scheduler
            .reconcile(
                observations,
                None,
                &TestClock(at),
                &runtime.power,
                &*runtime.service,
                &runtime.popup,
            )
            .await
            .unwrap();
        assert_eq!(runtime.scheduler.status().phase, phase);
        runtime.publish();
        runtime.apply_periodic_scan(scan()).await;
        assert!(runtime.catalog.is_empty());
        assert_eq!(settings.load_config().unwrap(), initial);
    }
    assert!(runtime.discovery_schedule.resume_after >= start + POST_GAME_SCAN_DELAY);
    runtime.discovery_schedule.resume_after = Instant::now();
    runtime.apply_periodic_scan(scan()).await;
    assert_eq!(runtime.catalog.len(), 1);
    assert_eq!(settings.load_config().unwrap().profiles.len(), 1);
}

#[tokio::test]
async fn replacement_is_revision_checked_and_invalid_updates_do_not_touch_disk() {
    let dir = IsolatedFiles::new();
    let settings = InteractiveGameFiles::isolated_mock(dir.0.clone());
    let mut initial = GameSchedulerConfig::default();
    initial.detection.use_game_config_store = false;
    settings.save_config(&initial).unwrap();
    let service = Arc::new(LegionService::new(MockHardware::default()));
    let (runtime, handle) =
        Runtime::initialize(service, settings.clone(), None, true, MockPower::Ac)
            .await
            .unwrap();
    let (shutdown, stop) = oneshot::channel();
    let task = tokio::spawn(runtime.run(stop));
    let valid = GameSchedulerConfig {
        enabled: true,
        ..initial
    };
    let change = |revision, config| Call::GameSchedulerReplaceConfig {
        revision,
        config: Box::new(config),
    };
    assert!(
        matches!(handle.request(change(0, valid.clone())).await.unwrap(), Outcome::Result(snapshot)
        if snapshot.extensions.as_ref().unwrap().game_scheduler.as_ref().unwrap().config_revision == 1)
    );
    let mut invalid = valid.clone();
    invalid.detection.poll_interval_ms = 1;
    assert!(matches!(
        handle.request(change(1, invalid)).await,
        Err(ApiError::InvalidValue)
    ));
    assert!(matches!(
        handle
            .request(change(0, GameSchedulerConfig::default()))
            .await,
        Err(ApiError::AutomationChanged)
    ));
    assert_eq!(settings.load_config().unwrap(), valid);
    assert!(
        matches!(handle.request(Call::GameSchedulerGetConfig).await.unwrap(), Outcome::GameSchedulerConfig(current) if *current == valid)
    );
    shutdown.send(()).unwrap();
    task.await.unwrap();
}

#[tokio::test]
async fn enabling_windows_discovery_starts_a_background_scan_with_scheduling_off() {
    let dir = IsolatedFiles::new();
    let settings = InteractiveGameFiles::isolated_mock(dir.0.clone());
    let mut initial = GameSchedulerConfig::default();
    initial.detection.use_game_config_store = false;
    settings.save_config(&initial).unwrap();
    let service = Arc::new(LegionService::new(MockHardware::default()));
    let (runtime, handle) =
        Runtime::initialize(service, settings.clone(), None, true, MockPower::Ac)
            .await
            .unwrap();
    let (shutdown, stop) = oneshot::channel();
    let task = tokio::spawn(runtime.run(stop));
    assert!(
        !settings
            .load_config()
            .unwrap()
            .detection
            .use_game_config_store
    );
    initial.detection.use_game_config_store = true;
    handle
        .request(Call::GameSchedulerReplaceConfig {
            revision: 0,
            config: Box::new(initial),
        })
        .await
        .unwrap();
    let saved = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let Outcome::GameSchedulerConfig(config) =
                handle.request(Call::GameSchedulerGetConfig).await.unwrap()
            else {
                panic!("expected scheduler configuration");
            };
            if !config.profiles.is_empty() {
                break config;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!saved.enabled);
    assert_eq!(saved.profiles.len(), 1);
    assert_eq!(settings.load_config().unwrap(), *saved);
    shutdown.send(()).unwrap();
    task.await.unwrap();
}

#[tokio::test]
async fn later_discoveries_are_appended_once_and_removed_games_stay_ignored() {
    let dir = IsolatedFiles::new();
    let settings = InteractiveGameFiles::isolated_mock(dir.0.clone());
    let service = Arc::new(LegionService::new(MockHardware::default()));
    let (mut runtime, _) =
        Runtime::initialize(service, settings.clone(), None, true, MockPower::Ac)
            .await
            .unwrap();
    let first = mock_game();
    runtime
        .save_discovered_games(std::slice::from_ref(&first))
        .await
        .unwrap();
    let mut second = mock_game();
    second.executable = "second.exe".into();
    second.full_path = Some(r"D:\Games\second.exe".into());
    let games = [first, second];
    runtime.save_discovered_games(&games).await.unwrap();
    assert_eq!(runtime.scheduler.status().config_revision, 2);
    let mut saved = settings.load_config().unwrap();
    assert_eq!(saved.profiles.len(), 2);
    let removed = saved.profiles.remove(0);
    saved.ignored_discoveries.push(removed.match_target);
    runtime.persist_config(saved.clone()).await.unwrap();
    runtime.save_discovered_games(&games).await.unwrap();
    assert_eq!(runtime.scheduler.status().config_revision, 3);
    assert_eq!(settings.load_config().unwrap(), saved);
}

#[tokio::test]
async fn background_discovery_preserves_a_malformed_config() {
    let dir = IsolatedFiles::new();
    let path = dir.0.join("game_scheduler.mock.toml");
    fs::write(&path, "enabled = [broken").unwrap();
    let settings = InteractiveGameFiles::isolated_mock(dir.0.clone());
    let service = Arc::new(LegionService::new(MockHardware::default()));
    let (mut runtime, _) = Runtime::initialize(service, settings, None, true, MockPower::Ac)
        .await
        .unwrap();
    runtime.save_discovered_games(&[mock_game()]).await.unwrap();
    assert!(!runtime.monitors_library());
    assert_eq!(fs::read_to_string(path).unwrap(), "enabled = [broken");
}

#[tokio::test]
async fn periodic_scan_merges_enabled_plugin_and_persists_after_plugin_disabled() {
    let dir = IsolatedFiles::in_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")));
    let source = dir.0.join("scanner-src");
    let library = dir.0.join("games");
    let game_dir = library.join("PluginTitle");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(&game_dir).unwrap();
    let exe_path = game_dir.join("PluginGame.exe");
    fs::write(&exe_path, b"not-executed").unwrap();
    fs::write(
        source.join("manifest.toml"),
        r#"
id = "bg-scanner"
version = "1.0.0"
host_version = 3
kind = "game_discovery"
title = "Background Scanner"
trust_tier = "development"
permissions = ["game_discovery_read"]

[[providers]]
id = "custom_dir"
label = "Custom Dir"
default_enabled = true
"#,
    )
    .unwrap();
    fs::write(
        source.join("plugin.lua"),
        r#"
return {
    discover = function()
        for _, root in ipairs(legion.roots()) do
            for _, entry in ipairs(legion.list_files(root)) do
                local sub = root .. "\\" .. entry
                for _, file in ipairs(legion.list_files(sub)) do
                    if file:lower():sub(-4) == ".exe" then
                        legion.candidate(sub .. "\\" .. file, entry)
                    end
                end
            end
        end
    end,
}
"#,
    )
    .unwrap();

    let registry = Arc::new(Registry::new(true, Some(dir.0.clone())));
    registry.allow_unsigned(true).unwrap();
    registry.import_unsigned(source.to_str().unwrap()).unwrap();
    let digest = registry
        .local_status()
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.id == "bg-scanner")
        .and_then(|item| item.fingerprint)
        .unwrap();
    let settings = InteractiveGameFiles::isolated_mock(dir.0.clone());
    let service = Arc::new(LegionService::new(MockHardware::default()));
    let (runtime, _handle) = Runtime::initialize(
        service,
        settings.clone(),
        Some(registry.clone()),
        true,
        MockPower::Ac,
    )
    .await
    .unwrap();
    let (shutdown, stop) = oneshot::channel();
    let task = tokio::spawn(runtime.run(stop));

    let await_profile = |name: &'static str| {
        let settings = &settings;
        async move {
            loop {
                let config = settings.load_config().unwrap();
                if config.profiles.iter().any(|profile| profile.name == name) {
                    break config;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    let initial = tokio::time::timeout(Duration::from_secs(5), await_profile("Legion Mock Game"))
        .await
        .unwrap();
    assert!(!initial.enabled);
    assert_eq!(initial.profiles.len(), 1);

    registry.approve_unsigned("bg-scanner", &digest).unwrap();
    registry
        .approve_user_directory("bg-scanner", library.to_str().unwrap())
        .unwrap();

    // Read from disk so the test does not wake the scheduler by sending IPC requests.
    let saved = tokio::time::timeout(Duration::from_secs(5), await_profile("PluginTitle"))
        .await
        .unwrap();
    assert!(
        saved
            .profiles
            .iter()
            .any(|p| p.match_target.matches("PluginGame.exe", exe_path.to_str()))
    );

    // Disable the plugin and verify the saved game remains in the persisted config for scheduling.
    registry.revoke_unsigned("bg-scanner", false).unwrap();
    assert!(registry.scan(false).unwrap().candidates.is_empty());
    let after_disable = settings.load_config().unwrap();
    assert!(
        after_disable
            .profiles
            .iter()
            .any(|p| p.name == "PluginTitle")
    );

    shutdown.send(()).unwrap();
    task.await.unwrap();
}
