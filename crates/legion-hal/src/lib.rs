use std::future::Future;

use legion_common::{HalError, PerformanceMode, Snapshot};

#[cfg(windows)]
pub mod backends;

pub const BASIC_MODES: [PerformanceMode; 3] = [
    PerformanceMode::Quiet,
    PerformanceMode::Balanced,
    PerformanceMode::Performance,
];

pub trait Hardware: Send + 'static {
    fn snapshot(&self) -> Snapshot;

    fn refresh(&mut self) -> impl Future<Output = ()> + Send;

    fn set_performance(
        &mut self,
        mode: PerformanceMode,
    ) -> impl Future<Output = Result<(), HalError>> + Send;

    fn set_battery_conservation(
        &mut self,
        enabled: bool,
    ) -> impl Future<Output = Result<(), HalError>> + Send;
}

#[derive(Default)]
pub struct MockHardware {
    mode: PerformanceMode,
    conservation: bool,
}

impl Hardware for MockHardware {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            mock: true,
            performance_mode: Some(self.mode),
            performance_modes: BASIC_MODES.to_vec(),
            battery_conservation: Some(self.conservation),
            machine: None,
            conflicts: Some(Vec::new()),
            telemetry: Default::default(),
        }
    }

    async fn refresh(&mut self) {}

    async fn set_performance(&mut self, mode: PerformanceMode) -> Result<(), HalError> {
        self.mode = mode;
        Ok(())
    }

    async fn set_battery_conservation(&mut self, enabled: bool) -> Result<(), HalError> {
        self.conservation = enabled;
        Ok(())
    }
}
