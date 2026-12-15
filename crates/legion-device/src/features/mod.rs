pub(crate) mod peripheral_locks;

use legion_common::{FeatureBackend, HalError};
use legion_hal::backends::{energy_drv::EnergyDriver, uefi, wmi::WmiHandle};

#[async_trait::async_trait]
pub trait HardwareFeature: Send + Sync {
    type State: Copy + Send + Sync;

    fn backend(&self) -> FeatureBackend;
    async fn get_state(&self) -> Result<Self::State, HalError>;
    async fn set_state(&self, state: Self::State) -> Result<Self::State, HalError>;
}

pub struct CompositeFeature<T>(Box<dyn HardwareFeature<State = T>>);

impl<T: Copy + Send + Sync> CompositeFeature<T> {
    pub async fn detect(
        candidates: impl IntoIterator<Item = Box<dyn HardwareFeature<State = T>>>,
    ) -> Option<(Self, T)> {
        for feature in candidates {
            match feature.get_state().await {
                Ok(state) => return Some((Self(feature), state)),
                Err(error) => {
                    tracing::debug!(?error, backend = ?feature.backend(), "feature probe failed")
                }
            }
        }
        None
    }

    pub fn backend(&self) -> FeatureBackend {
        self.0.backend()
    }

    pub async fn get_state(&self) -> Result<T, HalError> {
        self.0.get_state().await
    }

    pub async fn set_state(&self, state: T) -> Result<T, HalError> {
        self.0.set_state(state).await
    }
}

pub struct EnergyConservation;

#[async_trait::async_trait]
impl HardwareFeature for EnergyConservation {
    type State = bool;

    fn backend(&self) -> FeatureBackend {
        FeatureBackend::EnergyDrv
    }

    async fn get_state(&self) -> Result<bool, HalError> {
        energy_call(|driver| driver.conservation()).await
    }

    async fn set_state(&self, state: bool) -> Result<bool, HalError> {
        energy_call(move |driver| driver.set_conservation(state)).await
    }
}

async fn energy_call(
    operation: impl FnOnce(EnergyDriver) -> Result<bool, HalError> + Send + 'static,
) -> Result<bool, HalError> {
    tokio::task::spawn_blocking(move || operation(EnergyDriver::open()?))
        .await
        .map_err(|error| HalError::Backend(error.to_string()))?
}

pub struct WmiFlipToStart(pub WmiHandle);
pub struct UefiFlipToStart;

#[async_trait::async_trait]
impl HardwareFeature for WmiFlipToStart {
    type State = bool;

    fn backend(&self) -> FeatureBackend {
        FeatureBackend::LenovoWmi
    }

    async fn get_state(&self) -> Result<bool, HalError> {
        self.0.flip_to_start().await
    }

    async fn set_state(&self, state: bool) -> Result<bool, HalError> {
        self.0.set_flip_to_start(state).await
    }
}

#[async_trait::async_trait]
impl HardwareFeature for UefiFlipToStart {
    type State = bool;

    fn backend(&self) -> FeatureBackend {
        FeatureBackend::Uefi
    }

    async fn get_state(&self) -> Result<bool, HalError> {
        firmware_call(uefi::flip_to_start).await
    }

    async fn set_state(&self, state: bool) -> Result<bool, HalError> {
        firmware_call(move || uefi::set_flip_to_start(state)).await
    }
}

async fn firmware_call(
    call: impl FnOnce() -> Result<bool, HalError> + Send + 'static,
) -> Result<bool, HalError> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(|err| HalError::Backend(err.to_string()))?
}

pub struct Overdrive(pub WmiHandle, pub legion_hal::backends::wmi::OdBackend);

#[async_trait::async_trait]
impl HardwareFeature for Overdrive {
    type State = bool;
    fn backend(&self) -> FeatureBackend {
        FeatureBackend::LenovoWmi
    }
    async fn get_state(&self) -> Result<bool, HalError> {
        self.0.overdrive(self.1).await
    }
    async fn set_state(&self, state: bool) -> Result<bool, HalError> {
        self.0.set_overdrive(self.1, state).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Candidate(
        Result<bool, HalError>,
        Arc<Mutex<Vec<bool>>>,
        FeatureBackend,
    );

    #[async_trait::async_trait]
    impl HardwareFeature for Candidate {
        type State = bool;

        fn backend(&self) -> FeatureBackend {
            self.2
        }

        async fn get_state(&self) -> Result<bool, HalError> {
            self.0.clone()
        }

        async fn set_state(&self, state: bool) -> Result<bool, HalError> {
            self.1.lock().unwrap().push(state);
            Ok(state)
        }
    }

    #[tokio::test]
    async fn selects_first_successful_reader_and_writes_only_to_it() {
        let first = Arc::new(Mutex::new(Vec::new()));
        let second = Arc::new(Mutex::new(Vec::new()));
        let third = Arc::new(Mutex::new(Vec::new()));
        let candidates: [Box<dyn HardwareFeature<State = bool>>; 3] = [
            Box::new(Candidate(
                Err(HalError::Unsupported),
                first.clone(),
                FeatureBackend::LenovoWmi,
            )),
            Box::new(Candidate(Ok(false), second.clone(), FeatureBackend::Uefi)),
            Box::new(Candidate(
                Ok(true),
                third.clone(),
                FeatureBackend::EnergyDrv,
            )),
        ];
        let (feature, initial) = CompositeFeature::detect(candidates).await.unwrap();
        assert!(!initial);
        assert_eq!(feature.backend(), FeatureBackend::Uefi);
        feature.set_state(true).await.unwrap();
        assert!(first.lock().unwrap().is_empty());
        assert_eq!(*second.lock().unwrap(), [true]);
        assert!(third.lock().unwrap().is_empty());
    }
}
