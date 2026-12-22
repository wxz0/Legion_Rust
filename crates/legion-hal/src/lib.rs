//! Hardware abstraction traits, official Windows/Lenovo/NVIDIA backends, and [`MockHardware`].

use std::future::Future;

mod cpu_oc;

use legion_common::{
    AdvancedAction, AdvancedState, AlwaysOnUsbMode, BatteryHealth, ControllerVersion, CpuOcParam,
    CpuOverclockState, CustomPower, DEFAULT_FAN_TABLE, DisplayState, GpuOcBoundsSource,
    GpuOverclockState, GraphicsMode, HalError, InstantBootMode, KeyboardKind, LimitState,
    PerformanceMode, PowerLimit, ScreenBrightness, Snapshot, validate_fan_table,
};

#[cfg(windows)]
pub mod backends;

pub const BASIC_MODES: [PerformanceMode; 3] = [
    PerformanceMode::Quiet,
    PerformanceMode::Balanced,
    PerformanceMode::Performance,
];

pub trait CpuOverclockBackend: Send {
    fn state(&self) -> CpuOverclockState;
    fn set_enabled(&mut self, enabled: bool) -> Result<(), HalError>;
    fn set_param(&mut self, tune_id: u32, value: u32) -> Result<(), HalError>;
    fn apply_defaults(&mut self) -> Result<(), HalError>;
    fn reset(&mut self) -> Result<(), HalError>;
}

pub trait GpuOverclockBackend: Send {
    fn state(&self) -> GpuOverclockState;
    fn set_enabled(&mut self, enabled: bool) -> Result<(), HalError>;
    fn set_offsets(&mut self, core_mhz: i32, mem_mhz: i32) -> Result<(), HalError>;
    fn apply_defaults(&mut self) -> Result<(), HalError>;
    fn reset(&mut self) -> Result<(), HalError>;
}

#[derive(Clone, Debug)]
pub struct MockOverclock {
    pub cpu: CpuOverclockState,
    pub gpu: GpuOverclockState,
}

impl Default for MockOverclock {
    fn default() -> Self {
        Self {
            cpu: CpuOverclockState {
                supported: true,
                hardware_supported: Some(true),
                firmware_open: Some(true),
                effective: Some(false),
                bios_oc_enabled: true,
                firmware: None,
                mode_allowed: true,
                enabled: false,
                ac_fit: true,
                reboot_required: false,
                warning: None,
                params: vec![
                    CpuOcParam {
                        tune_id: 0x414D4401,
                        mode: 17,
                        name: "PBO 倍率".into(),
                        unit: "x".into(),
                        value: 1,
                        min: 1,
                        max: 10,
                        step: 1,
                        default_value: 1,
                        oc_default: 1,
                        scale: 1,
                        oc_order: 1,
                        noc_order: 1,
                        negative_display: false,
                    },
                    CpuOcParam {
                        tune_id: 0x414D4402,
                        mode: 17,
                        name: "最大加速频率偏移".into(),
                        unit: "MHz".into(),
                        value: 0,
                        min: 0,
                        max: 200,
                        step: 25,
                        default_value: 0,
                        oc_default: 50,
                        scale: 1,
                        oc_order: 2,
                        noc_order: 2,
                        negative_display: false,
                    },
                    CpuOcParam {
                        tune_id: 0x414D4403,
                        mode: 17,
                        name: "全核 Curve Optimizer 负压".into(),
                        unit: "档".into(),
                        value: 0,
                        min: 0,
                        max: 20,
                        step: 1,
                        default_value: 0,
                        oc_default: 5,
                        scale: 1,
                        oc_order: 3,
                        noc_order: 3,
                        negative_display: true,
                    },
                ],
            },
            gpu: GpuOverclockState {
                supported: true,
                mode_allowed: true,
                enabled: false,
                active: false,
                effective: Some(false),
                firmware_feature_id: None,
                firmware_value: None,
                paused: false,
                ac_fit: true,
                asleep: false,
                source: GpuOcBoundsSource::NvApiClamped,
                warning: None,
                core_offset_mhz: 0,
                core_min_mhz: -200,
                core_max_mhz: 200,
                core_step_mhz: 5,
                core_default_oc_mhz: 100,
                mem_offset_mhz: 0,
                mem_min_mhz: -500,
                mem_max_mhz: 400,
                mem_step_mhz: 10,
                mem_default_oc_mhz: 200,
            },
        }
    }
}

impl CpuOverclockBackend for MockOverclock {
    fn state(&self) -> CpuOverclockState {
        self.cpu.clone()
    }
    fn set_enabled(&mut self, enabled: bool) -> Result<(), HalError> {
        cpu_oc::apply(
            &mut self.cpu,
            AdvancedAction::SetCpuOverclock { enabled },
            |_| Ok(()),
        )
    }
    fn set_param(&mut self, tune_id: u32, value: u32) -> Result<(), HalError> {
        cpu_oc::apply(
            &mut self.cpu,
            AdvancedAction::SetCpuOcParam { tune_id, value },
            |_| Ok(()),
        )
    }
    fn apply_defaults(&mut self) -> Result<(), HalError> {
        cpu_oc::apply(
            &mut self.cpu,
            AdvancedAction::ApplyCpuOcDefaults,
            |_| Ok(()),
        )
    }
    fn reset(&mut self) -> Result<(), HalError> {
        cpu_oc::apply(&mut self.cpu, AdvancedAction::ResetCpuOverclock, |_| Ok(()))
    }
}

pub fn validate_gpu_offsets(
    state: &GpuOverclockState,
    core: i32,
    mem: i32,
) -> Result<(), HalError> {
    if !state.supported {
        return Err(HalError::Unsupported);
    }
    if state.asleep {
        return Err(HalError::GpuAsleep);
    }
    // A safety reset remains possible on battery and in Quiet.
    if (core, mem) == (0, 0) {
        return Ok(());
    }
    if !state.ac_fit {
        return Err(HalError::RequiresAc);
    }
    if !state.mode_allowed {
        return Err(HalError::Unsupported);
    }
    let valid = |value: i32, low: i32, high: i32, step: u32| {
        (low..=high).contains(&value) && step != 0 && value.abs_diff(low).is_multiple_of(step)
    };
    if !(-200..=200).contains(&core)
        || !(-500..=400).contains(&mem)
        || !valid(
            core,
            state.core_min_mhz,
            state.core_max_mhz,
            state.core_step_mhz,
        )
        || !valid(
            mem,
            state.mem_min_mhz,
            state.mem_max_mhz,
            state.mem_step_mhz,
        )
    {
        return Err(HalError::InvalidValue);
    }
    Ok(())
}

impl GpuOverclockBackend for MockOverclock {
    fn state(&self) -> GpuOverclockState {
        self.gpu.clone()
    }
    fn set_enabled(&mut self, enabled: bool) -> Result<(), HalError> {
        if enabled {
            GpuOverclockBackend::apply_defaults(self)?;
        } else {
            GpuOverclockBackend::reset(self)?;
        }
        self.gpu.enabled = enabled;
        Ok(())
    }
    fn set_offsets(&mut self, core_mhz: i32, mem_mhz: i32) -> Result<(), HalError> {
        validate_gpu_offsets(&self.gpu, core_mhz, mem_mhz)?;
        self.gpu.record_offsets([core_mhz, mem_mhz]);
        self.gpu.enabled |= self.gpu.active;
        Ok(())
    }
    fn apply_defaults(&mut self) -> Result<(), HalError> {
        self.set_offsets(self.gpu.core_default_oc_mhz, self.gpu.mem_default_oc_mhz)
    }
    fn reset(&mut self) -> Result<(), HalError> {
        self.set_offsets(0, 0)
    }
}

pub trait Hardware: Send + 'static {
    fn snapshot(&self) -> Snapshot;

    fn gpu_oc_restore_requested(&mut self) -> impl Future<Output = bool> + Send {
        std::future::ready(false)
    }

    fn refresh_gpu_oc(&mut self, _probe: bool) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }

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
    overclock: MockOverclock,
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
                extreme_watts: Some(65),
            },
            LimitState {
                limit: PowerLimit::CpuPl2,
                watts: 85,
                min_watts: 40,
                max_watts: 120,
                step_watts: 5,
                default_watts: 85,
                steps: Vec::new(),
                extreme_watts: Some(115),
            },
        ];
        // Extreme-mode values follow the 82WM capability table.
        for (limit, value, min, max, step, steps, extreme) in [
            (PowerLimit::CpuPeak, 102, 70, 150, 1, vec![], 145),
            (PowerLimit::CpuCrossLoad, 55, 30, 105, 1, vec![], 80),
            (PowerLimit::CpuTempLimit, 100, 85, 100, 1, vec![], 100),
            (PowerLimit::GpuTgp, 80, 55, 120, 1, vec![], 120),
            (PowerLimit::GpuBoost, 0, 0, 25, 0, vec![0, 5, 15, 25], 20),
            (PowerLimit::GpuTempLimit, 87, 75, 87, 1, vec![], 87),
            (PowerLimit::GpuTppOffset, 55, 15, 80, 1, vec![], 80),
            (PowerLimit::GpuToCpuBoost, 0, 0, 15, 1, vec![], 0),
        ] {
            limits.push(LimitState {
                limit,
                watts: value,
                min_watts: min,
                max_watts: max,
                step_watts: step,
                default_watts: value,
                steps,
                extreme_watts: Some(extreme),
            });
        }
        let overclock = MockOverclock::default();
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
                cpu_oc: Some(overclock.cpu.clone()),
                gpu_oc: Some(overclock.gpu.clone()),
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
            overclock,
        }
    }
}

impl MockHardware {
    pub fn set_cpu_conditions(&mut self, ac_fit: bool, bios_oc_enabled: bool) {
        self.overclock.cpu.ac_fit = ac_fit;
        self.overclock.cpu.bios_oc_enabled = bios_oc_enabled;
        self.advanced.cpu_oc = Some(self.overclock.cpu.clone());
    }

    pub fn set_gpu_conditions(&mut self, ac_fit: bool, asleep: bool) {
        self.overclock.gpu.ac_fit = ac_fit;
        self.overclock.gpu.asleep = asleep;
        self.advanced.gpu_oc = Some(self.overclock.gpu.clone());
    }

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
        let mut advanced = self.advanced.clone();
        if let Some(cpu) = advanced.cpu_oc.as_mut() {
            cpu.mode_allowed = matches!(self.mode, PerformanceMode::Performance)
                || advanced
                    .custom_power
                    .as_ref()
                    .is_some_and(|power| power.active);
        }
        if let Some(gpu) = advanced.gpu_oc.as_mut() {
            gpu.mode_allowed = self.mode != PerformanceMode::Quiet
                || advanced
                    .custom_power
                    .as_ref()
                    .is_some_and(|power| power.active);
            gpu.paused = gpu.enabled && (!gpu.mode_allowed || !gpu.ac_fit || gpu.asleep);
            if gpu.asleep {
                gpu.invalidate_offsets();
            }
        }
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
            advanced,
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
        self.overclock.gpu.mode_allowed = self.mode != PerformanceMode::Quiet
            || self
                .advanced
                .custom_power
                .as_ref()
                .is_some_and(|power| power.active);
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
            action @ (AdvancedAction::SetCpuOverclock { .. }
            | AdvancedAction::SetCpuOcParam { .. }
            | AdvancedAction::ApplyCpuOcDefaults
            | AdvancedAction::ResetCpuOverclock) => {
                self.overclock.cpu.mode_allowed = self.mode == PerformanceMode::Performance
                    || self
                        .advanced
                        .custom_power
                        .as_ref()
                        .is_some_and(|power| power.active);
                cpu_oc::apply(&mut self.overclock.cpu, action, |_| Ok(()))?;
            }
            AdvancedAction::SetGpuOverclock { enabled } => {
                GpuOverclockBackend::set_enabled(&mut self.overclock, enabled)?
            }
            AdvancedAction::SetGpuOcOffsets { core_mhz, mem_mhz } => {
                GpuOverclockBackend::set_offsets(&mut self.overclock, core_mhz, mem_mhz)?
            }
            AdvancedAction::ApplyGpuOcDefaults => {
                GpuOverclockBackend::apply_defaults(&mut self.overclock)?
            }
            AdvancedAction::ResetGpuOverclock => GpuOverclockBackend::reset(&mut self.overclock)?,
        }
        self.advanced.cpu_oc = Some(self.overclock.cpu.clone());
        self.advanced.gpu_oc = Some(self.overclock.gpu.clone());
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

    #[tokio::test]
    async fn cpu_reset_requires_mode_bios_and_ac_even_when_disabled() {
        let mut hw = MockHardware::default();
        for mode in [PerformanceMode::Quiet, PerformanceMode::Balanced] {
            hw.set_performance(mode).await.unwrap();
            assert!(
                hw.apply_advanced(AdvancedAction::ResetCpuOverclock)
                    .await
                    .is_err()
            );
        }
        hw.apply_advanced(AdvancedAction::ActivateCustomMode)
            .await
            .unwrap();
        hw.set_cpu_conditions(false, true);
        assert!(matches!(
            hw.apply_advanced(AdvancedAction::ResetCpuOverclock).await,
            Err(HalError::RequiresAc)
        ));
        hw.set_cpu_conditions(true, false);
        assert!(
            hw.apply_advanced(AdvancedAction::ResetCpuOverclock)
                .await
                .is_err()
        );
        hw.set_cpu_conditions(true, true);
        hw.apply_advanced(AdvancedAction::SetCpuOverclock { enabled: true })
            .await
            .unwrap();
        let prior = hw.snapshot().advanced.cpu_oc.unwrap();
        hw.set_performance(PerformanceMode::Quiet).await.unwrap();
        let after = hw.snapshot().advanced.cpu_oc.unwrap();
        assert!(after.enabled && after.reboot_required && !after.mode_allowed);
        assert_eq!(after.params, prior.params);
    }

    #[tokio::test]
    async fn mock_overclock_validates_mode_ranges_and_defaults() {
        let mut hardware = MockHardware::default();
        assert!(
            hardware
                .apply_advanced(AdvancedAction::SetGpuOverclock { enabled: true })
                .await
                .is_ok()
        );
        assert!(
            hardware
                .apply_advanced(AdvancedAction::SetGpuOcOffsets {
                    core_mhz: 205,
                    mem_mhz: 200,
                })
                .await
                .is_err()
        );
        hardware
            .set_performance(PerformanceMode::Performance)
            .await
            .unwrap();
        hardware
            .apply_advanced(AdvancedAction::SetCpuOverclock { enabled: true })
            .await
            .unwrap();
        assert!(
            hardware
                .apply_advanced(AdvancedAction::SetCpuOcParam {
                    tune_id: 0x414D4402,
                    value: 50,
                })
                .await
                .is_ok()
        );
        assert!(
            hardware
                .apply_advanced(AdvancedAction::SetCpuOcParam {
                    tune_id: 0x414D4402,
                    value: 55,
                })
                .await
                .is_err()
        );
        hardware
            .apply_advanced(AdvancedAction::ApplyGpuOcDefaults)
            .await
            .unwrap();
        let gpu = hardware.snapshot().advanced.gpu_oc.unwrap();
        assert_eq!((gpu.core_offset_mhz, gpu.mem_offset_mhz), (100, 200));
    }
}
