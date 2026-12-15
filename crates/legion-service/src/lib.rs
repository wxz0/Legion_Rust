use legion_common::{AdvancedAction, HalError, PerformanceMode, Snapshot};
use legion_hal::Hardware;
use tokio::sync::{Mutex, Notify, watch};

pub struct LegionService<H> {
    hardware: Mutex<H>,
    state: watch::Sender<Snapshot>,
    #[cfg(windows)]
    monitor_requested: Notify,
}

impl<H: Hardware> LegionService<H> {
    pub fn new(hardware: H) -> Self {
        let (state, _) = watch::channel(hardware.snapshot());
        Self {
            hardware: Mutex::new(hardware),
            state,
            #[cfg(windows)]
            monitor_requested: Notify::new(),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<Snapshot> {
        let receiver = self.state.subscribe();
        #[cfg(windows)]
        self.monitor_requested.notify_one();
        receiver
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.borrow().clone()
    }

    pub async fn set_performance(&self, mode: PerformanceMode) -> Result<Snapshot, HalError> {
        let mut hardware = self.hardware.lock().await;
        if !hardware.snapshot().performance_modes.contains(&mode) {
            return Err(HalError::Unsupported);
        }
        let result = hardware.set_performance(mode).await;
        let snapshot = self.publish(hardware.snapshot());
        result.map(|()| snapshot)
    }

    pub async fn set_battery_conservation(&self, enabled: bool) -> Result<Snapshot, HalError> {
        let mut hardware = self.hardware.lock().await;
        let result = hardware.set_battery_conservation(enabled).await;
        let snapshot = self.publish(hardware.snapshot());
        result.map(|()| snapshot)
    }

    pub async fn apply_advanced(&self, action: AdvancedAction) -> Result<Snapshot, HalError> {
        let mut hardware = self.hardware.lock().await;
        let result = hardware.apply_advanced(action).await;
        let snapshot = self.publish(hardware.snapshot());
        result.map(|()| snapshot)
    }

    fn publish(&self, mut snapshot: Snapshot) -> Snapshot {
        self.state.send_if_modified(|current| {
            snapshot.telemetry = current.telemetry;
            if *current == snapshot {
                return false;
            }
            current.clone_from(&snapshot);
            true
        });
        snapshot
    }
}

#[cfg(windows)]
impl<H: Hardware> LegionService<H> {
    pub async fn listen(&self) {
        use legion_common::HardwareEvent;
        use tokio::sync::broadcast::error::RecvError;
        let source = self.hardware.lock().await.events();
        if let Some(mut events) = source {
            loop {
                match events.recv().await {
                    Ok(HardwareEvent::Suspend) => {}
                    Ok(_) | Err(RecvError::Lagged(_)) => self.refresh().await,
                    Err(RecvError::Closed) => break,
                }
            }
        }
        std::future::pending::<()>().await;
    }

    async fn refresh(&self) {
        let mut hardware = self.hardware.lock().await;
        hardware.refresh().await;
        self.publish(hardware.snapshot());
    }

    pub async fn monitor(&self, mock: bool) {
        use legion_common::Telemetry;
        use legion_hal::backends::telemetry::SystemTelemetry;
        use tokio::time::{Duration, MissedTickBehavior, interval};

        loop {
            while self.state.receiver_count() == 0 {
                self.monitor_requested.notified().await;
            }
            let mut source = (!mock).then(SystemTelemetry::open);
            let mut ticks = interval(Duration::from_secs(1));
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut sample_number = 0u8;
            loop {
                tokio::select! {
                    biased;
                    _ = self.state.closed() => break,
                    _ = ticks.tick() => {
                        let sample = if let Some(source) = source.as_mut() {
                            source.sample()
                        } else {
                            Telemetry {
                                cpu_percent: Some(21 + sample_number % 12),
                                gpu_celsius: Some(43 + i32::from(sample_number % 5)),
                                battery_percent: Some(72),
                            }
                        };
                        self.update_telemetry(sample);
                        if sample_number.is_multiple_of(8) {
                            self.refresh().await;
                        }
                        sample_number = sample_number.wrapping_add(1);
                    }
                }
            }
            self.update_telemetry(Telemetry::default());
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
