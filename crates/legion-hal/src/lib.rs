use std::future::Future;

use legion_common::{
    AdvancedAction, AdvancedState, AlwaysOnUsbMode, BatteryHealth, ControllerVersion, CustomPower,
    DEFAULT_FAN_TABLE, DisplayState, GraphicsMode, HalError, InstantBootMode, KeyboardKind,
    LimitState, PerformanceMode, PowerLimit, ScreenBrightness, Snapshot, validate_fan_table,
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
    fn refresh_peripheral_locks(&mut self) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }

    #[cfg(windows)]
    fn events(&mut self) -> Option<tokio::sync::broadcast::Receiver<legion_common::HardwareEvent>> {
        None
    }

    #[cfg(windows)]
    fn refresh_white_backlight(&mut self) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }
    #[cfg(windows)]
    fn refresh_rate_hotkey(&mut self) -> impl Future<Output = ()> + Send {
        std::future::ready(())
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
        let mut limits = vec![
            LimitState {
                limit: PowerLimit::CpuPl1,
                watts: 45,
                min_watts: 20,
                max_watts: 70,
                step_watts: 5,
                default_watts: 45,
                steps: Vec::new(),
            },
            LimitState {
                limit: PowerLimit::CpuPl2,
                watts: 85,
                min_watts: 40,
                max_watts: 120,
                step_watts: 5,
                default_watts: 85,
                steps: Vec::new(),
            },
        ];
        for (limit, value, min, max, step, steps) in [
            (PowerLimit::CpuPeak, 102, 70, 150, 1, vec![]),
            (PowerLimit::CpuCrossLoad, 55, 30, 105, 1, vec![]),
            (PowerLimit::CpuTempLimit, 100, 85, 100, 1, vec![]),
            (PowerLimit::GpuTgp, 80, 55, 120, 1, vec![]),
            (PowerLimit::GpuBoost, 0, 0, 25, 0, vec![0, 5, 15, 25]),
            (PowerLimit::GpuTempLimit, 87, 75, 87, 1, vec![]),
            (PowerLimit::GpuTppOffset, 55, 15, 80, 1, vec![]),
            (PowerLimit::GpuToCpuBoost, 0, 0, 15, 1, vec![]),
        ] {
            limits.push(LimitState {
                limit,
                watts: value,
                min_watts: min,
                max_watts: max,
                step_watts: step,
                default_watts: value,
                steps,
            });
        }
        Self {
            mode: PerformanceMode::Balanced,
            conservation: false,
            advanced: AdvancedState {
                display: Some(DisplayState {
                    refresh_hz: 60,
                    rates_hz: vec![60, 165],
                }),
                graphics: Some(GraphicsMode::Hybrid),
                graphics_modes: vec![
                    GraphicsMode::Hybrid,
                    GraphicsMode::Discrete,
                    GraphicsMode::HybridIGpuOnly,
                    GraphicsMode::HybridAuto,
                ],
                graphics_requires_reboot: false,
                gpu_restart_supported: true,
                hdr: Some(false),
                overdrive: Some(false),
                panel: Some("CSO161B (模拟)".into()),
                discrete_gpu: None,
                custom_power_conflicts: Some(Vec::new()),
                custom_power: Some(CustomPower {
                    version: ControllerVersion::V2,
                    active: false,
                    limits,
                    firmware_fans: Vec::new(),
                    fan_full_speed: Some(false),
                    fan_table: Some(DEFAULT_FAN_TABLE),
                }),
                keyboard: Some(KeyboardKind::FourZone),
                keyboard_color: None,
                keyboard_brightness: Some(1),
                white_keyboard_max_level: None,
                keyboard_zones: None,
                rapid_charge: Some(false),
                always_on_usb: Some(AlwaysOnUsbMode::Off),
                battery_night_charge: Some(false),
                flip_to_start: Some(false),
                instant_boot: Some(InstantBootMode::Off),
                logo_light: Some(false),
                fn_lock: Some(false),
                win_key_lock: Some(false),
                touchpad_lock: Some(false),
                touchpad_lock_backend: Some(legion_common::FeatureBackend::PrecisionTouchpad),
                battery_health: Some(BatteryHealth {
                    designed_mwh: Some(80_000),
                    full_charge_mwh: Some(73_600),
                    cycle_count: Some(126),
                    rate_mw: Some(-12_800),
                    temp_deci_c: Some(238),
                    manufacture_date: Some("2023-12-11".into()),
                    first_use_date: Some("2024-06-04".into()),
                }),
                screen_brightness: Some(ScreenBrightness {
                    percent: 75,
                    levels: vec![10, 25, 50, 75, 100],
                }),
            },
        }
    }
}

impl MockHardware {
    fn active_custom(&mut self) -> Result<&mut CustomPower, HalError> {
        self.advanced
            .custom_power
            .as_mut()
            .filter(|power| power.active)
            .ok_or(HalError::Unsupported)
    }
}

impl Hardware for MockHardware {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            mock: true,
            agent_version: None,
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
            AdvancedAction::ScreenBrightness { percent } => {
                let display = self
                    .advanced
                    .screen_brightness
                    .as_mut()
                    .ok_or(HalError::Unsupported)?;
                if !display.levels.contains(&percent) {
                    return Err(HalError::InvalidValue);
                }
                display.percent = percent;
            }
            AdvancedAction::GraphicsMode { mode } => {
                self.advanced.graphics_requires_reboot |= (self.advanced.graphics
                    == Some(GraphicsMode::Discrete))
                    != (mode == GraphicsMode::Discrete);
                self.advanced.graphics = Some(mode);
            }
            AdvancedAction::Hdr { enabled } => self.advanced.hdr = Some(enabled),
            AdvancedAction::Overdrive { enabled } => self.advanced.overdrive = Some(enabled),
            AdvancedAction::RestartDiscreteGpu => {
                if self.advanced.graphics_requires_reboot
                    || !matches!(
                        self.advanced.graphics,
                        Some(GraphicsMode::Hybrid | GraphicsMode::HybridAuto)
                    )
                {
                    return Err(HalError::Conflict);
                }
            }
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
            AdvancedAction::FanFullSpeed { enabled } => {
                self.active_custom()?.fan_full_speed = Some(enabled);
            }
            AdvancedAction::FanTable { levels } => {
                validate_fan_table(&levels)?;
                let power = self.active_custom()?;
                power.fan_full_speed = Some(false);
                power.fan_table = Some(levels);
            }
            AdvancedAction::ResetFanTable => {
                let power = self.active_custom()?;
                power.fan_full_speed = Some(false);
                power.fan_table = Some(DEFAULT_FAN_TABLE);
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
            AdvancedAction::AlwaysOnUsb { mode } => self.advanced.always_on_usb = Some(mode),
            AdvancedAction::BatteryNightCharge { enabled } => {
                self.advanced.battery_night_charge = Some(enabled)
            }
            AdvancedAction::FlipToStart { enabled } => self.advanced.flip_to_start = Some(enabled),
            AdvancedAction::InstantBoot { mode } => self.advanced.instant_boot = Some(mode),
            AdvancedAction::LogoLight { enabled } => self.advanced.logo_light = Some(enabled),
            AdvancedAction::FnLock { enabled } => self.advanced.fn_lock = Some(enabled),
            AdvancedAction::WinKeyLock { enabled } => self.advanced.win_key_lock = Some(enabled),
            AdvancedAction::TouchpadLock { enabled } => self.advanced.touchpad_lock = Some(enabled),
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
    let setting = |id| limits.iter().find(|entry| entry.limit == id);
    if !setting(limit).ok_or(HalError::Unsupported)?.accepts(watts) {
        return Err(HalError::InvalidValue);
    }
    for (lower, upper) in [
        (PowerLimit::CpuPl1, PowerLimit::CpuPl2),
        (PowerLimit::CpuPl2, PowerLimit::CpuPeak),
    ] {
        if (limit == lower || limit == upper)
            && let (Some(lower_value), Some(upper_value)) = (setting(lower), setting(upper))
            && (if limit == lower {
                watts
            } else {
                lower_value.watts
            }) > (if limit == upper {
                watts
            } else {
                upper_value.watts
            })
        {
            return Err(HalError::InvalidValue);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_limit_enforces_firmware_step_and_pl1_pl2_order() {
        let hardware = MockHardware::default();
        let limits = &hardware.advanced.custom_power.as_ref().unwrap().limits;
        assert!(validate_power_limit(limits, PowerLimit::GpuBoost, 15).is_ok());
        assert!(validate_power_limit(limits, PowerLimit::GpuBoost, 10).is_err());
        assert!(validate_power_limit(limits, PowerLimit::CpuPeak, 80).is_err());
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
            Err(HalError::InvalidValue)
        ));
    }
}
