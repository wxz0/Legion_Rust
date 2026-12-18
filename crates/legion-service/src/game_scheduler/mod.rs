//! First-stage scheduler. Its caller serializes observations and manual override events;
//! game detection, platform popup and memory cleanup implementations are separate work packages.

mod config;
#[cfg(windows)]
pub mod detection;
mod session;
mod state;

pub use config::ConfigError;
#[cfg(windows)]
pub use config::InteractiveGameFiles;
pub use session::{
    AppliedMask, BaselineSnapshot, BaselineThermal, CustomSettings, GameSession, SessionStore,
};
pub use state::{ActionExecutor, Clock, GameObservation, GameScheduler, PopupSink, PowerProvider};

use legion_common::{AdvancedAction, ControlAction, PerformanceMode, Snapshot};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PeripheralLock {
    Fn,
    Touchpad,
    WinKey,
}

impl PeripheralLock {
    const ALL: [Self; 3] = [Self::Fn, Self::Touchpad, Self::WinKey];

    fn action(self, enabled: bool) -> ControlAction {
        let command = match self {
            Self::Fn => AdvancedAction::FnLock { enabled },
            Self::Touchpad => AdvancedAction::TouchpadLock { enabled },
            Self::WinKey => AdvancedAction::WinKeyLock { enabled },
        };
        ControlAction::Device { command }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManualOverrideEvent {
    ThermalMode,
    PeripheralLock(PeripheralLock),
}

impl ManualOverrideEvent {
    pub(crate) fn from_action(action: &ControlAction) -> Option<Self> {
        match action {
            ControlAction::Performance { .. }
            | ControlAction::Device {
                command:
                    AdvancedAction::ActivateCustomMode
                    | AdvancedAction::PowerLimit { .. }
                    | AdvancedAction::FanTable { .. }
                    | AdvancedAction::FanFullSpeed { .. }
                    | AdvancedAction::ResetFanTable
                    | AdvancedAction::SetCpuOverclock { .. }
                    | AdvancedAction::SetCpuOcParam { .. }
                    | AdvancedAction::ApplyCpuOcDefaults
                    | AdvancedAction::ResetCpuOverclock
                    | AdvancedAction::SetGpuOverclock { .. }
                    | AdvancedAction::SetGpuOcOffsets { .. }
                    | AdvancedAction::ApplyGpuOcDefaults
                    | AdvancedAction::ResetGpuOverclock,
            } => Some(Self::ThermalMode),
            ControlAction::Device { command, .. } => match command {
                AdvancedAction::FnLock { .. } => Some(Self::PeripheralLock(PeripheralLock::Fn)),
                AdvancedAction::TouchpadLock { .. } => {
                    Some(Self::PeripheralLock(PeripheralLock::Touchpad))
                }
                AdvancedAction::WinKeyLock { .. } => {
                    Some(Self::PeripheralLock(PeripheralLock::WinKey))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "mode")]
pub enum SoftwareMode {
    Standard(PerformanceMode),
    Custom,
}

impl SoftwareMode {
    #[cfg(any(windows, test))]
    pub(crate) fn from_action(action: &ControlAction) -> Option<Self> {
        match action {
            ControlAction::Performance { mode } => Some(Self::Standard(*mode)),
            ControlAction::Device {
                command: AdvancedAction::ActivateCustomMode,
            } => Some(Self::Custom),
            _ => None,
        }
    }

    pub(crate) fn from_snapshot(snapshot: &Snapshot) -> Option<Self> {
        if snapshot
            .advanced
            .custom_power
            .as_ref()
            .is_some_and(|power| power.active)
        {
            Some(Self::Custom)
        } else {
            snapshot.performance_mode.map(Self::Standard)
        }
    }

    pub(crate) fn action(self) -> ControlAction {
        match self {
            Self::Standard(mode) => ControlAction::Performance { mode },
            Self::Custom => ControlAction::Device {
                command: AdvancedAction::ActivateCustomMode,
            },
        }
    }
}

#[cfg(test)]
mod tests;
