use legion_common::{PerformanceMode, PowerSetting, Snapshot};
use serde::{Deserialize, Serialize};
use std::io;

use super::{PeripheralLock, SoftwareMode};

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct CustomSettings {
    pub limits: Vec<PowerSetting>,
    pub fan_table: Option<[u16; 10]>,
    pub fan_full_speed: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BaselineThermal {
    Standard { mode: PerformanceMode },
    Custom(CustomSettings),
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub struct BaselineSnapshot {
    pub thermal: Option<BaselineThermal>,
    // Custom knobs may remain changed even after returning to a standard mode.
    pub inactive_custom: Option<CustomSettings>,
    pub fn_lock: Option<bool>,
    pub touchpad_lock: Option<bool>,
    pub win_key_lock: Option<bool>,
}

impl BaselineSnapshot {
    pub fn capture(snapshot: &Snapshot) -> Self {
        let settings = snapshot.advanced.custom_power.as_ref().map(|power| {
            let mut limits: Vec<_> = power
                .limits
                .iter()
                .map(|limit| PowerSetting {
                    limit: limit.limit,
                    watts: limit.watts,
                })
                .collect();
            limits.sort_unstable_by_key(|limit| limit.limit as u8);
            CustomSettings {
                limits,
                fan_table: power.fan_table,
                fan_full_speed: power.fan_full_speed,
            }
        });
        let (thermal, inactive_custom) = match SoftwareMode::from_snapshot(snapshot) {
            Some(SoftwareMode::Custom) => (settings.map(BaselineThermal::Custom), None),
            Some(SoftwareMode::Standard(mode)) => {
                (Some(BaselineThermal::Standard { mode }), settings)
            }
            None => (None, None),
        };
        Self {
            thermal,
            inactive_custom,
            fn_lock: snapshot.advanced.fn_lock,
            touchpad_lock: snapshot.advanced.touchpad_lock,
            win_key_lock: snapshot.advanced.win_key_lock,
        }
    }

    pub(super) fn mode(&self) -> Option<SoftwareMode> {
        match self.thermal.as_ref()? {
            BaselineThermal::Custom(_) => Some(SoftwareMode::Custom),
            BaselineThermal::Standard { mode } => Some(SoftwareMode::Standard(*mode)),
        }
    }

    pub(super) fn custom(&self) -> Option<&CustomSettings> {
        match &self.thermal {
            Some(BaselineThermal::Custom(settings)) => Some(settings),
            _ => self.inactive_custom.as_ref(),
        }
    }

    pub(super) fn locks(&self) -> LockValues {
        LockValues {
            fn_lock: self.fn_lock,
            touchpad_lock: self.touchpad_lock,
            win_key_lock: self.win_key_lock,
        }
    }

    pub(super) fn set_mode(&mut self, mode: SoftwareMode) {
        let custom = self.custom().cloned();
        match mode {
            SoftwareMode::Standard(mode) => {
                self.thermal = Some(BaselineThermal::Standard { mode });
                self.inactive_custom = custom;
            }
            SoftwareMode::Custom => {
                self.thermal = custom.map(BaselineThermal::Custom);
                self.inactive_custom = None;
            }
        }
    }

    pub(super) fn custom_mut(&mut self) -> Option<&mut CustomSettings> {
        match &mut self.thermal {
            Some(BaselineThermal::Custom(settings)) => Some(settings),
            _ => self.inactive_custom.as_mut(),
        }
    }

    pub(super) fn same_thermal(&self, other: &Self) -> bool {
        self.thermal == other.thermal && self.inactive_custom == other.inactive_custom
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub struct LockValues {
    fn_lock: Option<bool>,
    touchpad_lock: Option<bool>,
    win_key_lock: Option<bool>,
}

impl LockValues {
    pub(super) fn get(self, lock: PeripheralLock) -> Option<bool> {
        match lock {
            PeripheralLock::Fn => self.fn_lock,
            PeripheralLock::Touchpad => self.touchpad_lock,
            PeripheralLock::WinKey => self.win_key_lock,
        }
    }

    pub(super) fn set(&mut self, lock: PeripheralLock, value: Option<bool>) {
        *match lock {
            PeripheralLock::Fn => &mut self.fn_lock,
            PeripheralLock::Touchpad => &mut self.touchpad_lock,
            PeripheralLock::WinKey => &mut self.win_key_lock,
        } = value;
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub struct AppliedMask {
    pub thermal: Option<BaselineSnapshot>,
    pub locks: LockValues,
}

impl AppliedMask {
    pub(super) fn is_empty(&self) -> bool {
        self.thermal.is_none() && self.locks == LockValues::default()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub(super) struct PowerPlanChange {
    pub previous: String,
    pub applied: String,
    // Written to the journal before switching the Windows plan.
    pub pending: Option<String>,
}

impl PowerPlanChange {
    pub fn owns(&self, current: &str) -> bool {
        self.applied.eq_ignore_ascii_case(current)
            || self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.eq_ignore_ascii_case(current))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct GameSession {
    pub baseline: BaselineSnapshot,
    pub applied: AppliedMask,
    // Write-ahead target for a crash after the hardware write but before readback was saved.
    #[serde(default)]
    pub pending_thermal: Option<BaselineSnapshot>,
    #[serde(default)]
    pub pending_mode_only: bool,
    // True when the scheduler may have changed Custom knobs independently of changing mode.
    #[serde(default)]
    pub custom_dirty: bool,
    pub paused: bool,
    // Once taken over by the user, a lock is left alone for the rest of this session.
    pub manual_locks: Vec<PeripheralLock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) power_plan_change: Option<PowerPlanChange>,
    #[serde(default)]
    pub(super) manual_power_plan: bool,
}

impl GameSession {
    pub(super) fn new(baseline: BaselineSnapshot) -> Self {
        Self {
            baseline,
            applied: AppliedMask::default(),
            pending_thermal: None,
            pending_mode_only: false,
            custom_dirty: false,
            paused: false,
            manual_locks: Vec::new(),
            power_plan_change: None,
            manual_power_plan: false,
        }
    }
}

pub trait SessionStore: Send + Sync {
    fn load(&self) -> io::Result<Option<GameSession>>;
    fn save(&self, session: &GameSession) -> io::Result<()>;
    fn clear(&self) -> io::Result<()>;
}
