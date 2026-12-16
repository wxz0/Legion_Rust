use super::*;
use legion_hal::MockHardware;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

struct IsolatedFiles(PathBuf);

impl IsolatedFiles {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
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
        let _ = fs::remove_file(self.0.join("game_scheduler.mock.toml"));
        let _ = fs::remove_dir(&self.0);
    }
}

#[tokio::test]
async fn replacement_is_revision_checked_and_invalid_updates_do_not_touch_disk() {
    let dir = IsolatedFiles::new();
    let settings = InteractiveGameFiles::isolated_mock(dir.0.clone());
    let service = Arc::new(LegionService::new(MockHardware::default()));
    let (runtime, handle, _menu) =
        Runtime::initialize(service, settings.clone(), true, MockPower::Ac)
            .await
            .unwrap();
    let (shutdown, stop) = oneshot::channel();
    let task = tokio::spawn(runtime.run(stop));
    let valid = GameSchedulerConfig {
        enabled: true,
        ..Default::default()
    };
    let change = |revision, config| Call::GameSchedulerReplaceConfig {
        revision,
        config: Box::new(config),
    };
    assert!(
        matches!(handle.request(change(0, valid.clone()), false).await.unwrap(), Outcome::Result(snapshot)
        if snapshot.extensions.as_ref().unwrap().game_scheduler.as_ref().unwrap().config_revision == 1)
    );
    let mut invalid = valid.clone();
    invalid.detection.poll_interval_ms = 1;
    assert!(matches!(
        handle.request(change(1, invalid), false).await,
        Err(ApiError::InvalidValue)
    ));
    assert!(matches!(
        handle
            .request(change(0, GameSchedulerConfig::default()), false)
            .await,
        Err(ApiError::AutomationChanged)
    ));
    assert_eq!(settings.load_config().unwrap(), valid);
    assert!(
        matches!(handle.request(Call::GameSchedulerGetConfig, false).await.unwrap(), Outcome::GameSchedulerConfig(current) if *current == valid)
    );
    shutdown.send(()).unwrap();
    task.await.unwrap();
}
