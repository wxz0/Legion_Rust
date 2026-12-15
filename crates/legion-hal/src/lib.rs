use std::future::Future;

use legion_common::{HalError, PerformanceMode, Snapshot};

pub trait Hardware: Send + 'static {
    fn snapshot(&self) -> Snapshot;

    fn set_performance(
        &mut self,
        mode: PerformanceMode,
    ) -> impl Future<Output = Result<(), HalError>> + Send;
}

#[derive(Default)]
pub struct MockHardware {
    mode: PerformanceMode,
}

impl Hardware for MockHardware {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            mock: true,
            performance_mode: Some(self.mode),
        }
    }

    async fn set_performance(&mut self, mode: PerformanceMode) -> Result<(), HalError> {
        self.mode = mode;
        Ok(())
    }
}
