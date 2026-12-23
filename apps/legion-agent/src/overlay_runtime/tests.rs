use super::*;
use legion_common::game_scheduler::{GameSchedulerPhase, GameSchedulerStatus};
use legion_hal::MockHardware;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "legion-overlay-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("overlay.mock.toml"));
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
fn visibility_requires_an_enabled_overlay_with_metrics_and_a_matching_game_mode() {
    for enabled in [false, true] {
        for game in [false, true] {
            for display_mode in [OverlayDisplayMode::Always, OverlayDisplayMode::OnlyInGame] {
                let mut config = OverlayConfig {
                    enabled,
                    display_mode,
                    ..Default::default()
                };
                assert_eq!(
                    should_show(&config, game),
                    enabled && (display_mode == OverlayDisplayMode::Always || game)
                );
                config.metrics = serde_json::from_str(r#"{"fps":false,"one_percent_low":false,"cpu_mhz":false,"cpu_percent":false,"gpu_mhz":false,"gpu_percent":false,"gpu_power":false,"gpu_vram_percent":false,"memory_percent":false}"#).unwrap();
                assert!(!should_show(&config, game));
            }
        }
    }
}

#[tokio::test]
async fn mock_game_visibility_releases_sampling_and_failed_revisions_preserve_disk() {
    let fixture = Fixture::new();
    let files = OverlayFiles::new(true, Some(fixture.0.clone()));
    let service = Arc::new(LegionService::new(MockHardware::default()));
    let (mut runtime, _) = Runtime::initialize(service.clone(), files.clone(), true).await;
    let config = OverlayConfig {
        enabled: true,
        display_mode: OverlayDisplayMode::OnlyInGame,
        ..Default::default()
    };
    runtime.replace(0, config.clone()).await.unwrap();
    assert_eq!(runtime.revision, 1);
    assert_eq!(files.load().unwrap(), config);
    assert!(!runtime.status().visible);
    assert!(runtime.sampling.is_none());

    service.update_game_scheduler_status(GameSchedulerStatus {
        phase: GameSchedulerPhase::Active,
        ..Default::default()
    });
    runtime.reconcile().await;
    assert!(runtime.status().visible && runtime.status().fps_active);
    assert!(!runtime.status().exclusive_fullscreen);
    runtime.exclusive_fullscreen_at = Some(Instant::now());
    assert!(runtime.status().exclusive_fullscreen);
    let active_demand = runtime.sampling.as_ref().unwrap().demand;
    assert!(active_demand.gpu_metrics);
    assert!(active_demand.gpu_power);
    assert!(!active_demand.gpu_processes);
    assert!(!active_demand.control_refresh);
    assert!(!active_demand.wmi_thermal);
    assert!(runtime.etw.is_none());

    let mut without_gpu = config.clone();
    let metrics = &mut without_gpu.metrics;
    metrics.gpu_mhz = false;
    metrics.gpu_percent = false;
    metrics.gpu_power = false;
    metrics.gpu_vram_percent = false;
    metrics.gpu_fan_rpm = true;
    assert!(matches!(
        runtime.replace(0, without_gpu.clone()).await,
        Err(ApiError::OverlayChanged)
    ));
    assert_eq!(files.load().unwrap(), config);
    runtime.replace(1, without_gpu.clone()).await.unwrap();
    let updated_demand = runtime.sampling.as_ref().unwrap().demand;
    assert!(!updated_demand.gpu_metrics);
    assert!(!updated_demand.gpu_power);
    assert!(!updated_demand.gpu_processes);
    assert!(updated_demand.wmi_thermal);
    assert_eq!(files.load().unwrap(), without_gpu);

    service.update_game_scheduler_status(GameSchedulerStatus {
        phase: GameSchedulerPhase::RestorePending { remaining_secs: 2 },
        ..Default::default()
    });
    runtime.reconcile().await;
    assert!(runtime.sampling.is_none());
    assert!(!runtime.status().visible && !runtime.status().fps_active);

    let path = fixture.0.join("overlay.mock.toml");
    fs::write(&path, "invalid = [").unwrap();
    assert!(files.load().is_err());
    drop(runtime);
    let (runtime, _) = Runtime::initialize(service, files, true).await;
    assert!(!runtime.config.enabled);
    assert_eq!(fs::read_to_string(path).unwrap(), "invalid = [");
}
