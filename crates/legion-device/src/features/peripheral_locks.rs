use legion_common::{AdvancedState, FeatureBackend, HalError};
use legion_hal::backends::{
    touchpad,
    wmi::{GameZoneLock, WmiHandle},
};

use super::{CompositeFeature, HardwareFeature, energy_call};
use crate::quirks::{Feature, Policy};

#[derive(Default)]
pub struct PeripheralLocks {
    fn_inverted: Option<bool>,
    win_key: bool,
    touchpad: Option<CompositeFeature<bool>>,
}

impl PeripheralLocks {
    pub async fn detect(
        wmi: &WmiHandle,
        fn_inverted: Option<bool>,
        policy: &Policy,
        state: &mut AdvancedState,
    ) -> Self {
        let fn_inverted = fn_inverted.filter(|_| !policy.disabled.contains(&Feature::FnLock));
        let (fn_lock, win_key, touchpad) = tokio::join!(
            async {
                if let Some(inverted) = fn_inverted {
                    energy_call(move |driver| driver.fn_lock(inverted))
                        .await
                        .ok()
                } else {
                    None
                }
            },
            async {
                if policy.disabled.contains(&Feature::WinKeyLock) {
                    None
                } else {
                    wmi.peripheral_lock(GameZoneLock::WinKey).await.ok()
                }
            },
            async {
                if policy.disabled.contains(&Feature::TouchpadLock) {
                    None
                } else {
                    CompositeFeature::detect([
                        Box::new(PrecisionTouchpad(wmi.clone()))
                            as Box<dyn HardwareFeature<State = bool>>,
                        Box::new(GameZoneTouchpad(wmi.clone())),
                    ])
                    .await
                }
            },
        );
        state.fn_lock = fn_lock;
        state.win_key_lock = win_key;
        state.touchpad_lock = touchpad.as_ref().map(|(_, value)| *value);
        state.touchpad_lock_backend = touchpad.as_ref().map(|(feature, _)| feature.backend());
        if let Some((feature, _)) = &touchpad {
            tracing::debug!(backend = ?feature.backend(), "touchpad lock detected");
        }
        Self {
            fn_inverted: fn_inverted.filter(|_| fn_lock.is_some()),
            win_key: win_key.is_some(),
            touchpad: touchpad.map(|(feature, _)| feature),
        }
    }

    pub async fn read(&self, wmi: &WmiHandle, state: &mut AdvancedState) {
        (state.fn_lock, state.win_key_lock, state.touchpad_lock) = tokio::join!(
            async {
                if let Some(inverted) = self.fn_inverted {
                    energy_call(move |driver| driver.fn_lock(inverted))
                        .await
                        .ok()
                } else {
                    None
                }
            },
            async {
                if self.win_key {
                    wmi.peripheral_lock(GameZoneLock::WinKey).await.ok()
                } else {
                    None
                }
            },
            async {
                if let Some(control) = &self.touchpad {
                    control.get_state().await.ok()
                } else {
                    None
                }
            },
        );
    }

    pub async fn set_fn(&self, enabled: bool) -> Result<(), HalError> {
        let inverted = self.fn_inverted.ok_or(HalError::Unsupported)?;
        energy_call(move |driver| {
            driver.set_fn_lock(enabled, inverted)?;
            driver.fn_lock(inverted)
        })
        .await
        .map(|_| ())
    }

    pub async fn set_win(&self, wmi: &WmiHandle, enabled: bool) -> Result<(), HalError> {
        if !self.win_key {
            return Err(HalError::Unsupported);
        }
        wmi.set_peripheral_lock(GameZoneLock::WinKey, enabled).await
    }

    pub async fn set_touchpad(&self, enabled: bool) -> Result<(), HalError> {
        self.touchpad
            .as_ref()
            .ok_or(HalError::Unsupported)?
            .set_state(enabled)
            .await
            .map(|_| ())
    }
}

struct PrecisionTouchpad(WmiHandle);
struct GameZoneTouchpad(WmiHandle);

#[async_trait::async_trait]
impl HardwareFeature for PrecisionTouchpad {
    type State = bool;
    fn backend(&self) -> FeatureBackend {
        FeatureBackend::PrecisionTouchpad
    }
    async fn get_state(&self) -> Result<bool, HalError> {
        if !self.0.precision_touchpad_supported().await? {
            return Err(HalError::Unsupported);
        }
        touchpad::locked()
    }
    async fn set_state(&self, state: bool) -> Result<bool, HalError> {
        self.get_state().await?;
        tokio::task::spawn_blocking(move || touchpad::set_locked(state))
            .await
            .map_err(|error| HalError::Backend(error.to_string()))?
    }
}

#[async_trait::async_trait]
impl HardwareFeature for GameZoneTouchpad {
    type State = bool;
    fn backend(&self) -> FeatureBackend {
        FeatureBackend::LenovoWmi
    }
    async fn get_state(&self) -> Result<bool, HalError> {
        self.0.peripheral_lock(GameZoneLock::Touchpad).await
    }
    async fn set_state(&self, state: bool) -> Result<bool, HalError> {
        self.0
            .set_peripheral_lock(GameZoneLock::Touchpad, state)
            .await?;
        Ok(state)
    }
}
