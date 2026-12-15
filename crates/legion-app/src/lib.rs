#![cfg(windows)]

use std::sync::atomic::{AtomicU64, Ordering};

use legion_common::{AdvancedAction, PerformanceMode, Snapshot};
use legion_ipc::{Endpoint, IpcError, Subscription};
use legion_protocol::Call;

pub struct Client {
    endpoint: Endpoint,
    sequence: AtomicU64,
}

impl Client {
    pub fn new(mock: bool) -> Result<Self, IpcError> {
        Ok(Self {
            endpoint: Endpoint::current(mock)?,
            sequence: AtomicU64::new(1),
        })
    }

    pub async fn snapshot(&self) -> Result<Snapshot, IpcError> {
        self.request(Call::GetState).await
    }

    pub async fn set_performance(&self, mode: PerformanceMode) -> Result<Snapshot, IpcError> {
        self.request(Call::SetPerformance { mode }).await
    }

    pub async fn set_battery_conservation(&self, enabled: bool) -> Result<Snapshot, IpcError> {
        self.request(Call::SetBatteryConservation { enabled }).await
    }

    pub async fn apply(&self, action: AdvancedAction) -> Result<Snapshot, IpcError> {
        self.request(Call::Apply(action)).await
    }

    // Calling again after a disconnect always retrieves a fresh snapshot first.
    pub async fn subscribe(&self) -> Result<(Snapshot, Subscription), IpcError> {
        legion_ipc::subscribe(&self.endpoint, self.next_id()).await
    }

    async fn request(&self, call: Call) -> Result<Snapshot, IpcError> {
        legion_ipc::request(&self.endpoint, self.next_id(), call).await
    }

    fn next_id(&self) -> u64 {
        self.sequence.fetch_add(1, Ordering::Relaxed)
    }
}
