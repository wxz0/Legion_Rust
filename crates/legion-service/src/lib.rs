use legion_common::{HalError, PerformanceMode, Snapshot};
use legion_hal::Hardware;
use tokio::sync::{Mutex, watch};

pub struct LegionService<H> {
    hardware: Mutex<H>,
    state: watch::Sender<Snapshot>,
}

impl<H: Hardware> LegionService<H> {
    pub fn new(hardware: H) -> Self {
        let (state, _) = watch::channel(hardware.snapshot());
        Self {
            hardware: Mutex::new(hardware),
            state,
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<Snapshot> {
        self.state.subscribe()
    }

    pub async fn set_performance(&self, mode: PerformanceMode) -> Result<Snapshot, HalError> {
        let mut hardware = self.hardware.lock().await;
        if hardware.snapshot().performance_mode.is_none() {
            return Err(HalError::Unsupported);
        }
        let result = hardware.set_performance(mode).await;
        let snapshot = hardware.snapshot();
        self.state.send_if_modified(|current| {
            if *current == snapshot {
                return false;
            }
            current.clone_from(&snapshot);
            true
        });
        result.map(|()| snapshot)
    }
}
