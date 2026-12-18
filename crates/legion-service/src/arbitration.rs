use std::{collections::BTreeMap, time::Duration};

use legion_common::{AdvancedAction, ControlAction, HalError, Snapshot};
use tokio::time::Instant;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ControlOrigin {
    User,
    GameScheduler,
    Pipeline,
    Plugin(String),
}

impl ControlOrigin {
    fn priority(&self) -> u8 {
        match self {
            Self::User => 1,
            Self::GameScheduler => 2,
            Self::Pipeline => 3,
            Self::Plugin(_) => 4,
        }
    }

    fn duration(&self) -> Duration {
        Duration::from_secs(match self {
            Self::User => 60,
            Self::GameScheduler => 30,
            Self::Pipeline => 12,
            Self::Plugin(_) => 30,
        })
    }
}

#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
enum Resource {
    Performance,
    Battery,
    AlwaysOnUsb,
    FlipToStart,
    InstantBoot,
    LogoLight,
    Display,
    ScreenBrightness,
    Graphics,
    Keyboard,
    FnLock,
    WinKeyLock,
    TouchpadLock,
}

impl From<&ControlAction> for Resource {
    fn from(action: &ControlAction) -> Self {
        match action {
            ControlAction::Performance { .. } => Self::Performance,
            ControlAction::Conservation { .. } => Self::Battery,
            ControlAction::Device { command } => match command {
                AdvancedAction::RefreshRate { .. }
                | AdvancedAction::Hdr { .. }
                | AdvancedAction::Overdrive { .. } => Self::Display,
                AdvancedAction::ScreenBrightness { .. } => Self::ScreenBrightness,
                AdvancedAction::GraphicsMode { .. } | AdvancedAction::RestartDiscreteGpu => {
                    Self::Graphics
                }
                AdvancedAction::RapidCharge { .. } | AdvancedAction::BatteryNightCharge { .. } => {
                    Self::Battery
                }
                AdvancedAction::AlwaysOnUsb { .. } => Self::AlwaysOnUsb,
                AdvancedAction::FlipToStart { .. } => Self::FlipToStart,
                AdvancedAction::InstantBoot { .. } => Self::InstantBoot,
                AdvancedAction::LogoLight { .. } => Self::LogoLight,
                AdvancedAction::ActivateCustomMode
                | AdvancedAction::PowerLimit { .. }
                | AdvancedAction::FanFullSpeed { .. }
                | AdvancedAction::FanTable { .. }
                | AdvancedAction::ResetFanTable
                | AdvancedAction::SetCpuOverclock { .. }
                | AdvancedAction::SetCpuOcParam { .. }
                | AdvancedAction::ApplyCpuOcDefaults
                | AdvancedAction::ResetCpuOverclock
                | AdvancedAction::SetGpuOverclock { .. }
                | AdvancedAction::SetGpuOcOffsets { .. }
                | AdvancedAction::ApplyGpuOcDefaults
                | AdvancedAction::ResetGpuOverclock => Self::Performance,
                AdvancedAction::KeyboardColor { .. }
                | AdvancedAction::KeyboardZones { .. }
                | AdvancedAction::KeyboardBrightness { .. } => Self::Keyboard,
                AdvancedAction::FnLock { .. } => Self::FnLock,
                AdvancedAction::WinKeyLock { .. } => Self::WinKeyLock,
                AdvancedAction::TouchpadLock { .. } => Self::TouchpadLock,
            },
        }
    }
}

struct Lease {
    origin: ControlOrigin,
    expires: Instant,
    applied: ControlAction,
    previous: Option<ControlAction>,
}

#[derive(Default)]
pub(crate) struct Arbiter {
    leases: BTreeMap<Resource, Lease>,
}

impl Arbiter {
    pub fn check(
        &self,
        action: &ControlAction,
        origin: &ControlOrigin,
        now: Instant,
    ) -> Result<(), HalError> {
        if let Some(active) = self.leases.get(&Resource::from(action))
            && active.expires > now
            && active.origin != *origin
            && active.origin.priority() <= origin.priority()
        {
            return Err(HalError::ControlLease);
        }
        Ok(())
    }

    pub fn set(
        &mut self,
        action: ControlAction,
        origin: ControlOrigin,
        state: &Snapshot,
        now: Instant,
    ) {
        let resource = Resource::from(&action);
        let previous = if matches!(origin, ControlOrigin::Plugin(_)) {
            self.leases
                .get(&resource)
                .filter(|lease| lease.origin == origin)
                .map(|lease| lease.previous.clone())
                .unwrap_or_else(|| restorable(&action, state))
        } else {
            None
        };
        let expires = now + origin.duration();
        self.leases.insert(
            resource,
            Lease {
                origin,
                expires,
                applied: action,
                previous,
            },
        );
    }

    pub(crate) fn release_user_thermal(&mut self) {
        if self
            .leases
            .get(&Resource::Performance)
            .is_some_and(|lease| lease.origin == ControlOrigin::User)
        {
            self.leases.remove(&Resource::Performance);
        }
    }

    pub fn next_expiry(&self) -> Option<Instant> {
        self.leases
            .values()
            .filter(|lease| matches!(lease.origin, ControlOrigin::Plugin(_)))
            .map(|lease| lease.expires)
            .min()
    }

    pub fn release(
        &mut self,
        state: &Snapshot,
        ids: &[String],
        now: Instant,
    ) -> Vec<ControlAction> {
        let mut restore = Vec::new();
        self.leases.retain(|_, lease| {
            let muted = matches!(&lease.origin, ControlOrigin::Plugin(id) if ids.contains(id));
            if !muted && lease.expires > now {
                return true;
            }
            if restorable(&lease.applied, state).as_ref() == Some(&lease.applied)
                && let Some(previous) = lease.previous.take()
            {
                restore.push(previous);
            }
            false
        });
        restore
    }
}

fn restorable(action: &ControlAction, state: &Snapshot) -> Option<ControlAction> {
    match action {
        ControlAction::Performance { .. } => state
            .performance_mode
            .map(|mode| ControlAction::Performance { mode }),
        ControlAction::Conservation { .. } => state
            .battery_conservation
            .map(|enabled| ControlAction::Conservation { enabled }),
        ControlAction::Device {
            command: AdvancedAction::ScreenBrightness { .. },
        } => state
            .advanced
            .screen_brightness
            .as_ref()
            .map(|brightness| ControlAction::Device {
                command: AdvancedAction::ScreenBrightness {
                    percent: brightness.percent,
                },
            }),
        ControlAction::Device { .. } => None,
    }
}
