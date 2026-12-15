use legion_common::{
    AdvancedAction, AdvancedState, BiosVersion, DriverHealth, DriverStatus, HalError,
    HardwareEvent, MachineInformation, PerformanceMode, PowerLimit, Snapshot,
};
use legion_hal::{
    BASIC_MODES, Hardware,
    backends::{
        display,
        energy_drv::EnergyDriver,
        keyboard,
        notifications::WindowNotifications,
        power::power_status,
        wmi::{FirmwareProbe, WmiHandle},
    },
};

use crate::{
    cache::{self, Fingerprint},
    features::{CompositeFeature, EnergyConservation, HardwareFeature},
    quirks::{Feature, Policy, Quirks},
};

pub struct WindowsHardware {
    wmi: WmiHandle,
    battery: Option<CompositeFeature<bool>>,
    snapshot: Snapshot,
    notifications: Option<WindowNotifications>,
    policy: Policy,
    requested_custom_mode: bool,
    verified_limits: Vec<(PowerLimit, u32)>,
}

impl WindowsHardware {
    pub async fn detect(quirks: Quirks, use_cache: bool) -> Result<Self, HalError> {
        let wmi = WmiHandle::start().await?;
        let (identity, energy_health) = tokio::join!(
            wmi.identify(),
            tokio::task::spawn_blocking(EnergyDriver::health),
        );
        let identity = identity
            .inspect_err(|error| tracing::warn!(%error, "machine identification unavailable"))
            .ok();
        let lenovo = identity
            .as_ref()
            .is_some_and(|id| id.manufacturer.eq_ignore_ascii_case("Lenovo"));
        let machine_type = identity
            .as_ref()
            .and_then(|id| id.model.as_deref())
            .and_then(machine_type);
        let bios_version = identity
            .as_ref()
            .and_then(|id| id.bios_version.clone())
            .map(BiosVersion::parse);
        let cache = if use_cache && lenovo {
            let fingerprint = machine_type
                .as_deref()
                .zip(bios_version.as_ref())
                .filter(|(_, bios)| bios.version.is_some())
                .map(|(kind, version)| Fingerprint::new(kind, &version.raw));
            cache::default_path().zip(fingerprint)
        } else {
            None
        };
        let cached_mask = cache
            .as_ref()
            .and_then(|(path, fingerprint)| cache::load(path, fingerprint));
        let firmware = wmi
            .probe(cached_mask)
            .await
            .unwrap_or_else(|error| FirmwareProbe {
                health: DriverStatus::from(&error),
                ..FirmwareProbe::default()
            });
        if !firmware.feature_mask_cached
            && let (Some((path, fingerprint)), Some(mask)) = (cache, firmware.feature_mask)
            && let Err(error) = cache::save(&path, fingerprint, mask)
        {
            tracing::debug!(%error, "could not save firmware profile");
        }
        let vendor_modes = if lenovo {
            supported_modes(&firmware)
        } else {
            Vec::new()
        };
        let mut battery = None;
        let energy_drv = energy_health.unwrap_or(DriverStatus::Failed);
        if lenovo && energy_drv == DriverStatus::Ready {
            let candidate: Box<dyn HardwareFeature<State = bool>> = Box::new(EnergyConservation);
            battery = CompositeFeature::detect([candidate]).await;
        }
        let mut advanced = AdvancedState {
            display: display::status().ok(),
            rapid_charge: if battery.is_some() {
                rapid_charge().await
            } else {
                None
            },
            ..AdvancedState::default()
        };
        if lenovo {
            let (graphics, power, lighting) = tokio::join!(
                wmi.graphics_mode(),
                wmi.custom_power(),
                tokio::task::spawn_blocking(keyboard::detect)
            );
            advanced.graphics = graphics.ok();
            advanced.custom_power = power.ok();
            if let Ok(Ok((kind, brightness))) = lighting {
                advanced.keyboard = Some(kind);
                advanced.keyboard_brightness = brightness;
            }
        }
        let mut machine = MachineInformation {
            model: identity
                .as_ref()
                .and_then(|id| id.system_family.clone().or_else(|| id.model.clone())),
            machine_type,
            bios_version,
            drivers: DriverHealth {
                lenovo_wmi: firmware.health,
                energy_drv,
            },
            firmware_feature_mask: firmware.feature_mask,
            battery_backend: battery.as_ref().map(|(feature, _)| feature.backend()),
            firmware_profile_cached: firmware.feature_mask_cached,
            applied_quirks: Vec::new(),
        };
        let policy = if lenovo {
            quirks.policy(&machine)
        } else {
            Policy::default()
        };
        machine.applied_quirks.clone_from(&policy.applied);
        let snapshot = Snapshot {
            mock: false,
            performance_mode: firmware.mode.filter(|_| lenovo),
            performance_modes: vendor_modes,
            battery_conservation: battery.as_ref().map(|(_, state)| *state),
            machine: Some(machine),
            conflicts: wmi.conflicts().await.ok(),
            telemetry: Default::default(),
            advanced,
            active_plugins: Vec::new(),
            extensions: None,
        };
        Ok(Self {
            wmi,
            battery: battery.map(|(feature, _)| feature),
            snapshot,
            notifications: None,
            policy,
            requested_custom_mode: false,
            verified_limits: Vec::new(),
        })
    }

    async fn check_conflicts(&mut self) -> Result<(), HalError> {
        let conflicts = self.wmi.conflicts().await;
        self.snapshot.conflicts = conflicts.as_ref().ok().cloned();
        if conflicts.is_ok_and(|names| names.is_empty()) {
            return Ok(());
        }
        Err(HalError::Conflict)
    }
}

impl Hardware for WindowsHardware {
    fn thermal_monitor(&self) -> Option<WmiHandle> {
        self.snapshot
            .machine
            .as_ref()
            .filter(|machine| machine.drivers.lenovo_wmi == DriverStatus::Ready)
            .map(|_| self.wmi.clone())
    }

    fn snapshot(&self) -> Snapshot {
        let mut state = self.snapshot.clone();
        for feature in &self.policy.disabled {
            match feature {
                Feature::PerformanceMode => {
                    state.performance_modes.clear();
                    state.performance_mode = None;
                }
                Feature::BatteryConservation => {
                    state.battery_conservation = None;
                    state.advanced.rapid_charge = None;
                }
                Feature::CustomPower => state.advanced.custom_power = None,
                Feature::CustomFanCurve => {
                    if let Some(mode) = state.advanced.custom_power.as_mut() {
                        mode.firmware_fans.clear();
                    }
                }
                Feature::GraphicsMode => state.advanced.graphics = None,
                Feature::DisplayRefresh => state.advanced.display = None,
                Feature::KeyboardRgb => {
                    state.advanced.keyboard = None;
                    state.advanced.keyboard_brightness = None;
                    state.advanced.keyboard_color = None;
                    state.advanced.keyboard_zones = None;
                }
            }
        }
        state
    }

    async fn refresh(&mut self) {
        let was_custom = self
            .snapshot
            .advanced
            .custom_power
            .as_ref()
            .is_some_and(|mode| mode.active);
        self.snapshot.conflicts = self.wmi.conflicts().await.ok();
        if !self.snapshot.performance_modes.is_empty() || self.snapshot.performance_mode.is_some() {
            self.snapshot.performance_mode = self.wmi.performance().await.ok().flatten();
        }
        if let Some(battery) = &self.battery {
            self.snapshot.battery_conservation = battery.get_state().await.ok();
            self.snapshot.advanced.rapid_charge = rapid_charge().await;
        }
        self.snapshot.advanced.display = display::status().ok();
        if self.snapshot.advanced.custom_power.is_some()
            && let Ok(power) = self.wmi.custom_power().await
        {
            self.snapshot.advanced.custom_power = Some(power);
        }
        if was_custom && self.snapshot.performance_mode.is_some() {
            self.requested_custom_mode = false;
            self.verified_limits.clear();
        }
    }

    async fn resume(&mut self) {
        if !self.policy.reapply_custom_mode_on_resume || !self.requested_custom_mode {
            self.refresh().await;
            return;
        }
        let limits = self.verified_limits.clone();
        let result = async {
            self.apply_advanced(AdvancedAction::ActivateCustomMode)
                .await?;
            for (limit, watts) in limits {
                self.apply_advanced(AdvancedAction::PowerLimit { limit, watts })
                    .await?;
            }
            Ok::<(), HalError>(())
        }
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, "custom mode could not be restored on resume");
        }
        self.refresh().await;
    }

    fn events(&mut self) -> Option<tokio::sync::broadcast::Receiver<HardwareEvent>> {
        let receiver = self.wmi.events();
        if self.notifications.is_none() {
            self.notifications = WindowNotifications::start(self.wmi.event_sender())
                .inspect_err(|error| tracing::warn!(%error, "Windows notifications unavailable"))
                .ok();
        }
        Some(receiver)
    }

    async fn set_performance(&mut self, mode: PerformanceMode) -> Result<(), HalError> {
        if self.policy.disabled.contains(&Feature::PerformanceMode)
            || !self.snapshot.performance_modes.contains(&mode)
        {
            return Err(HalError::Unsupported);
        }
        self.check_conflicts().await?;
        if mode == PerformanceMode::Performance && power_status()?.ACLineStatus != 1 {
            return Err(HalError::RequiresAc);
        }
        let result = async {
            if self.policy.quiet_to_performance_via_balanced
                && mode == PerformanceMode::Performance
                && self.wmi.performance().await? == Some(PerformanceMode::Quiet)
            {
                if !self
                    .snapshot
                    .performance_modes
                    .contains(&PerformanceMode::Balanced)
                {
                    return Err(HalError::Unsupported);
                }
                self.wmi.set_performance(PerformanceMode::Balanced).await?;
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                self.check_conflicts().await?;
                if power_status()?.ACLineStatus != 1 {
                    return Err(HalError::RequiresAc);
                }
            }
            self.wmi.set_performance(mode).await
        }
        .await;
        self.snapshot.performance_mode = match &result {
            Ok(()) => Some(mode),
            Err(_) => self.wmi.performance().await.ok().flatten(),
        };
        if let Some(custom) = self.snapshot.advanced.custom_power.as_mut() {
            custom.active = custom.active && result.is_err();
        }
        if result.is_ok() {
            self.requested_custom_mode = false;
            self.verified_limits.clear();
        }
        result
    }

    async fn set_battery_conservation(&mut self, enabled: bool) -> Result<(), HalError> {
        if self.policy.disabled.contains(&Feature::BatteryConservation) {
            return Err(HalError::Unsupported);
        }
        self.check_conflicts().await?;
        let battery = self.battery.as_ref().ok_or(HalError::Unsupported)?;
        let result = battery.set_state(enabled).await;
        self.snapshot.battery_conservation = match &result {
            Ok(state) => Some(*state),
            Err(_) => battery.get_state().await.ok(),
        };
        self.snapshot.advanced.rapid_charge = rapid_charge().await;
        result.map(|_| ())
    }

    async fn apply_advanced(&mut self, action: AdvancedAction) -> Result<(), HalError> {
        let feature = match &action {
            AdvancedAction::RefreshRate { .. } => Feature::DisplayRefresh,
            AdvancedAction::GraphicsMode { .. } => Feature::GraphicsMode,
            AdvancedAction::RapidCharge { .. } => Feature::BatteryConservation,
            AdvancedAction::ActivateCustomMode | AdvancedAction::PowerLimit { .. } => {
                Feature::CustomPower
            }
            AdvancedAction::KeyboardColor { .. }
            | AdvancedAction::KeyboardZones { .. }
            | AdvancedAction::KeyboardBrightness { .. } => Feature::KeyboardRgb,
        };
        if self.policy.disabled.contains(&feature) {
            return Err(HalError::Unsupported);
        }
        self.check_conflicts().await?;
        match action {
            AdvancedAction::RapidCharge { enabled } => {
                if self.snapshot.advanced.rapid_charge.is_none() {
                    return Err(HalError::Unsupported);
                }
                let result = run_blocking(move || {
                    EnergyDriver::open()?.set_rapid_charge(enabled).map(|_| ())
                })
                .await;
                let battery = self.battery.as_ref().ok_or(HalError::Unsupported)?;
                self.snapshot.battery_conservation = battery.get_state().await.ok();
                self.snapshot.advanced.rapid_charge = rapid_charge().await;
                result
            }
            AdvancedAction::RefreshRate { hz } => {
                let result = display::set_refresh_rate(hz);
                self.snapshot.advanced.display = display::status().ok();
                result
            }
            AdvancedAction::GraphicsMode { mode } => {
                if self.snapshot.advanced.graphics.is_none() {
                    return Err(HalError::Unsupported);
                }
                let result = self.wmi.set_graphics_mode(mode).await;
                self.snapshot.advanced.graphics = self.wmi.graphics_mode().await.ok();
                result
            }
            action @ (AdvancedAction::ActivateCustomMode | AdvancedAction::PowerLimit { .. }) => {
                if self.snapshot.advanced.custom_power.is_none() {
                    return Err(HalError::Unsupported);
                }
                let result = match action {
                    AdvancedAction::PowerLimit { limit, watts } => {
                        let result = self.wmi.set_power_limit(limit, watts).await;
                        if result.is_ok() {
                            self.verified_limits
                                .retain(|&(existing, _)| existing != limit);
                            self.verified_limits.push((limit, watts));
                        }
                        result
                    }
                    _ => self.wmi.set_custom_mode().await,
                };
                self.snapshot.advanced.custom_power = self.wmi.custom_power().await.ok();
                self.snapshot.performance_mode = self.wmi.performance().await.ok().flatten();
                if result.is_ok() {
                    self.requested_custom_mode = true;
                }
                result
            }
            action @ (AdvancedAction::KeyboardColor { .. }
            | AdvancedAction::KeyboardZones { .. }) => {
                if self.snapshot.advanced.keyboard != Some(legion_common::KeyboardKind::FourZone) {
                    return Err(HalError::Unsupported);
                }
                let level = self
                    .snapshot
                    .advanced
                    .keyboard_brightness
                    .unwrap_or(1)
                    .clamp(1, 2);
                let (colors, uniform) = match action {
                    AdvancedAction::KeyboardColor { color } => ([color; 4], Some(color)),
                    AdvancedAction::KeyboardZones { colors } => (
                        colors,
                        colors
                            .iter()
                            .all(|color| *color == colors[0])
                            .then_some(colors[0]),
                    ),
                    _ => unreachable!(),
                };
                run_blocking(move || keyboard::set_zones(colors, level)).await?;
                self.snapshot.advanced.keyboard_color = uniform;
                self.snapshot.advanced.keyboard_zones = Some(colors);
                self.snapshot.advanced.keyboard_brightness = Some(level);
                Ok(())
            }
            AdvancedAction::KeyboardBrightness { level } => {
                if self.snapshot.advanced.keyboard.is_none() {
                    return Err(HalError::Unsupported);
                }
                let colors = self.snapshot.advanced.keyboard_zones;
                run_blocking(move || keyboard::set_brightness(level, colors)).await?;
                self.snapshot.advanced.keyboard_brightness = Some(level);
                Ok(())
            }
        }
    }
}

async fn rapid_charge() -> Option<bool> {
    tokio::task::spawn_blocking(|| {
        EnergyDriver::open()
            .ok()?
            .charge_modes()
            .ok()
            .map(|(_, rapid)| rapid)
    })
    .await
    .ok()
    .flatten()
}

async fn run_blocking(
    call: impl FnOnce() -> Result<(), HalError> + Send + 'static,
) -> Result<(), HalError> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(|error| HalError::Backend(error.to_string()))?
}

fn supported_modes(firmware: &FirmwareProbe) -> Vec<PerformanceMode> {
    if !firmware.smart_fan {
        return Vec::new();
    }
    let Some(mask) = firmware.power_mode_mask else {
        return firmware.mode.into_iter().collect();
    };
    BASIC_MODES
        .into_iter()
        .enumerate()
        .filter_map(|(bit, mode)| (mask & (1 << bit) != 0).then_some(mode))
        .collect()
}

fn machine_type(model: &str) -> Option<String> {
    let prefix = model.get(..4)?;
    prefix
        .bytes()
        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        .then(|| prefix.to_owned())
}
