use std::future::Future;

use legion_common::{
    AdvancedAction, AdvancedState, ControllerVersion, CustomPower, DisplayState, GraphicsMode,
    HalError, KeyboardKind, LimitState, PerformanceMode, PowerLimit, Snapshot,
};

#[cfg(windows)]
pub mod backends;

pub const BASIC_MODES: [PerformanceMode; 3] = [
    PerformanceMode::Quiet,
    PerformanceMode::Balanced,
    PerformanceMode::Performance,
];

pub trait Hardware: Send + 'static {
    fn snapshot(&self) -> Snapshot;

    #[cfg(windows)]
    fn thermal_monitor(&self) -> Option<backends::wmi::WmiHandle> {
        None
    }

    fn refresh(&mut self) -> impl Future<Output = ()> + Send;
    fn resume(&mut self) -> impl Future<Output = ()> + Send;

    #[cfg(windows)]
    fn events(&mut self) -> Option<tokio::sync::broadcast::Receiver<legion_common::HardwareEvent>> {
        None
    }

    fn set_performance(
        &mut self,
        mode: PerformanceMode,
    ) -> impl Future<Output = Result<(), HalError>> + Send;

    fn set_battery_conservation(
        &mut self,
        enabled: bool,
    ) -> impl Future<Output = Result<(), HalError>> + Send;

    fn apply_advanced(
        &mut self,
        action: AdvancedAction,
    ) -> impl Future<Output = Result<(), HalError>> + Send;
}

pub struct MockHardware {
    mode: PerformanceMode,
    conservation: bool,
    advanced: AdvancedState,
}

impl Default for MockHardware {
    fn default() -> Self {
        let limits = vec![
            LimitState {
                limit: PowerLimit::CpuPl1,
                watts: 45,
                min_watts: 20,
                max_watts: 70,
                step_watts: 5,
                default_watts: 45,
            },
            LimitState {
                limit: PowerLimit::CpuPl2,
                watts: 85,
                min_watts: 40,
                max_watts: 120,
                step_watts: 5,
                default_watts: 85,
            },
        ];
        Self {
            mode: PerformanceMode::Balanced,
            conservation: false,
            advanced: AdvancedState {
                display: Some(DisplayState {
                    refresh_hz: 60,
                    rates_hz: vec![60, 165],
                }),
                graphics: Some(GraphicsMode::Hybrid),
                custom_power: Some(CustomPower {
                    version: ControllerVersion::V2,
                    active: false,
                    limits,
                    firmware_fans: Vec::new(),
                }),
                keyboard: Some(KeyboardKind::FourZone),
                keyboard_color: None,
                keyboard_brightness: Some(1),
                keyboard_zones: None,
                rapid_charge: Some(false),
            },
        }
    }
}

impl Hardware for MockHardware {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            mock: true,
            performance_mode: self
                .advanced
                .custom_power
                .as_ref()
                .is_some_and(|mode| !mode.active)
                .then_some(self.mode),
            performance_modes: BASIC_MODES.to_vec(),
            battery_conservation: Some(self.conservation),
            machine: None,
            conflicts: Some(Vec::new()),
            telemetry: Default::default(),
            advanced: self.advanced.clone(),
            active_plugins: Vec::new(),
            extensions: None,
        }
    }

    async fn refresh(&mut self) {}

    async fn resume(&mut self) {}

    async fn set_performance(&mut self, mode: PerformanceMode) -> Result<(), HalError> {
        self.mode = mode;
        if let Some(custom) = self.advanced.custom_power.as_mut() {
            custom.active = false;
        }
        Ok(())
    }

    async fn set_battery_conservation(&mut self, enabled: bool) -> Result<(), HalError> {
        self.conservation = enabled;
        if enabled {
            self.advanced.rapid_charge = Some(false);
        }
        Ok(())
    }

    async fn apply_advanced(&mut self, action: AdvancedAction) -> Result<(), HalError> {
        match action {
            AdvancedAction::RefreshRate { hz } => {
                let display = self
                    .advanced
                    .display
                    .as_mut()
                    .ok_or(HalError::Unsupported)?;
                if !display.rates_hz.contains(&hz) {
                    return Err(HalError::InvalidValue);
                }
                display.refresh_hz = hz;
            }
            AdvancedAction::GraphicsMode { mode } => self.advanced.graphics = Some(mode),
            AdvancedAction::ActivateCustomMode => {
                self.advanced
                    .custom_power
                    .as_mut()
                    .ok_or(HalError::Unsupported)?
                    .active = true;
            }
            AdvancedAction::PowerLimit { limit, watts } => {
                let power = self
                    .advanced
                    .custom_power
                    .as_mut()
                    .filter(|settings| settings.active)
                    .ok_or(HalError::Unsupported)?;
                validate_power_limit(&power.limits, limit, watts)?;
                if let Some(setting) = power.limits.iter_mut().find(|entry| entry.limit == limit) {
                    setting.watts = watts;
                }
            }
            AdvancedAction::KeyboardColor { color } => {
                self.advanced.keyboard_color = Some(color);
                self.advanced.keyboard_zones = Some([color; 4]);
            }
            AdvancedAction::KeyboardZones { colors } => {
                self.advanced.keyboard_color = colors
                    .iter()
                    .all(|color| *color == colors[0])
                    .then_some(colors[0]);
                self.advanced.keyboard_zones = Some(colors);
            }
            AdvancedAction::KeyboardBrightness { level } if level <= 2 => {
                self.advanced.keyboard_brightness = Some(level)
            }
            AdvancedAction::KeyboardBrightness { .. } => return Err(HalError::InvalidValue),
            AdvancedAction::RapidCharge { enabled } => {
                self.advanced.rapid_charge = Some(enabled);
                if enabled {
                    self.conservation = false;
                }
            }
        }
        Ok(())
    }
}

pub fn validate_power_limit(
    limits: &[LimitState],
    limit: PowerLimit,
    watts: u32,
) -> Result<(), HalError> {
    let setting = |id| {
        limits
            .iter()
            .find(|entry| entry.limit == id)
            .ok_or(HalError::Unsupported)
    };
    if !setting(limit)?.accepts(watts) {
        return Err(HalError::InvalidValue);
    }
    match limit {
        PowerLimit::CpuPl1 if watts > setting(PowerLimit::CpuPl2)?.watts => {
            Err(HalError::InvalidValue)
        }
        PowerLimit::CpuPl2 if watts < setting(PowerLimit::CpuPl1)?.watts => {
            Err(HalError::InvalidValue)
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_limit_enforces_firmware_step_and_pl1_pl2_order() {
        let hardware = MockHardware::default();
        let limits = &hardware.advanced.custom_power.as_ref().unwrap().limits;
        assert!(validate_power_limit(limits, PowerLimit::CpuPl1, 50).is_ok());
        assert!(matches!(
            validate_power_limit(limits, PowerLimit::CpuPl1, 51),
            Err(HalError::InvalidValue)
        ));
        assert!(matches!(
            validate_power_limit(limits, PowerLimit::CpuPl2, 40),
            Err(HalError::InvalidValue)
        ));
        assert!(matches!(
            validate_power_limit(limits, PowerLimit::GpuTgp, 50),
            Err(HalError::Unsupported)
        ));
    }
}
