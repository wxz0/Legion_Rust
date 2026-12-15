use legion_common::{FeatureBackend, HalError};
use legion_hal::backends::energy_drv::EnergyDriver;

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Candidate(Result<bool, HalError>, Arc<Mutex<Vec<bool>>>);

    #[async_trait::async_trait]
    impl HardwareFeature for Candidate {
        type State = bool;

        fn backend(&self) -> FeatureBackend {
            FeatureBackend::EnergyDrv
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
            Box::new(Candidate(Err(HalError::Unsupported), first.clone())),
            Box::new(Candidate(Ok(false), second.clone())),
            Box::new(Candidate(Ok(true), third.clone())),
        ];
        let (feature, initial) = CompositeFeature::detect(candidates).await.unwrap();
        assert!(!initial);
        feature.set_state(true).await.unwrap();
        assert!(first.lock().unwrap().is_empty());
        assert_eq!(*second.lock().unwrap(), [true]);
        assert!(third.lock().unwrap().is_empty());
    }
}
