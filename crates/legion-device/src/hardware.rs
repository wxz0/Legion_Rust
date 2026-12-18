use std::time::{Duration, Instant};

use legion_common::{
    AdvancedAction, AdvancedState, AlwaysOnUsbMode, BatteryHealth, DriverStatus, GraphicsMode,
    HalError, HardwareEvent, KeyboardKind, PerformanceMode, Snapshot,
};
use legion_hal::{
    GpuOverclockBackend, Hardware,
    backends::{
        battery as battery_pack, display,
        energy_drv::EnergyDriver,
        gpu, keyboard,
        notifications::WindowNotifications,
        power::power_status,
        wmi::{OdBackend, WmiHandle},
    },
};

use crate::{
    controllers::godmode::GodMode,
    detection,
    features::{
        CompositeFeature, EnergyConservation, HardwareFeature, Overdrive, UefiFlipToStart,
        WmiFlipToStart, peripheral_locks::PeripheralLocks,
    },
    quirks::{Feature, Policy, Quirks},
};

#[derive(Clone, Copy)]
enum WhiteKeyboardBackend {
    LightingWmi,
    EnergyDriver,
}

pub struct WindowsHardware {
    gpu_oc: Option<gpu::NvApiGpuOc>,
    white_keyboard: Option<WhiteKeyboardBackend>,
    peripheral_locks: PeripheralLocks,
    wmi: WmiHandle,
    battery: Option<CompositeFeature<bool>>,
    flip_to_start: Option<CompositeFeature<bool>>,
    instant_boot: bool,
    flip_last_read: Instant,
    overdrive: Option<CompositeFeature<bool>>,
    last_display_wmi: Instant,
    energy_power_settings: bool,
    snapshot: Snapshot,
    notifications: Option<WindowNotifications>,
    policy: Policy,
    godmode: GodMode,
}

impl WindowsHardware {
    pub async fn detect(quirks: Quirks, use_cache: bool) -> Result<Self, HalError> {
        let wmi = WmiHandle::start().await?;
        let (identity, energy_health, screen_brightness) = tokio::join!(
            wmi.identify(),
            tokio::task::spawn_blocking(EnergyDriver::health),
            wmi.screen_brightness(),
        );
        let detected = detection::probe(&wmi, identity, use_cache).await;
        let lenovo = detected.lenovo;
        let mut battery = None;
        let energy_drv = energy_health.unwrap_or(DriverStatus::Failed);
        if lenovo && energy_drv == DriverStatus::Ready {
            let candidate: Box<dyn HardwareFeature<State = bool>> = Box::new(EnergyConservation);
            battery = CompositeFeature::detect([candidate]).await;
        }
        let energy_power_settings = lenovo && energy_drv == DriverStatus::Ready;
        let (pack, flip_to_start, instant_boot) = tokio::join!(
            read_power_settings(energy_power_settings),
            async {
                if !lenovo {
                    return None;
                }
                let candidates: [Box<dyn HardwareFeature<State = bool>>; 2] = [
                    Box::new(WmiFlipToStart(wmi.clone())),
                    Box::new(UefiFlipToStart),
                ];
                CompositeFeature::detect(candidates).await
            },
            async {
                if !lenovo {
                    return None;
                }
                wmi.instant_boot().await.ok()
            },
        );
        let display = display::readings();
        let mut advanced = AdvancedState {
            always_on_usb: pack.usb,
            battery_night_charge: pack.night_charge,
            flip_to_start: flip_to_start.as_ref().map(|(_, state)| *state),
            instant_boot,
            custom_power_conflicts: if lenovo {
                wmi.tuning_conflicts().await.ok()
            } else {
                None
            },
            display: display.display,
            hdr: display.hdr,
            panel: display.panel,
            battery_health: pack.health,
            screen_brightness: screen_brightness.ok(),
            rapid_charge: if battery.is_some() {
                rapid_charge().await
            } else {
                None
            },
            ..AdvancedState::default()
        };
        let mut white_keyboard = None;
        let mut overdrive = None;
        if lenovo {
            let (graphics, power, lighting, logo_light, od) = tokio::join!(
                wmi.graphics_modes(),
                wmi.custom_power(),
                tokio::task::spawn_blocking(keyboard::detect),
                wmi.logo_light(),
                CompositeFeature::detect([
                    Box::new(Overdrive(wmi.clone(), OdBackend::Capability))
                        as Box<dyn HardwareFeature<State = bool>>,
                    Box::new(Overdrive(wmi.clone(), OdBackend::GameZone)),
                ]),
            );
            if let Ok((mode, modes)) = graphics {
                advanced.graphics = Some(mode);
                advanced.graphics_modes = modes;
                advanced.gpu_restart_supported = true;
            }
            if let Some((feature, state)) = od {
                advanced.overdrive = Some(state);
                overdrive = Some(feature);
            }
            advanced.logo_light = logo_light.ok();
            advanced.custom_power = power.ok();
            if let Ok(Ok((kind, brightness))) = lighting {
                advanced.keyboard = Some(kind);
                advanced.keyboard_brightness = brightness;
            } else if matches!(lighting, Ok(Err(HalError::Unsupported))) {
                let energy_lighting = if energy_drv == DriverStatus::Ready {
                    run_blocking(|| EnergyDriver::open()?.white_keyboard())
                        .await
                        .ok()
                } else {
                    None
                };
                // A positively probed EnergyDrv interface works independently of Lenovo WMI access.
                let white = match energy_lighting {
                    Some(state) => Some((WhiteKeyboardBackend::EnergyDriver, state)),
                    None => wmi
                        .probe_white_keyboard()
                        .await
                        .ok()
                        .map(|state| (WhiteKeyboardBackend::LightingWmi, state)),
                };
                if let Some((backend, (level, max_level))) = white {
                    tracing::debug!(level, max_level, "white keyboard detected");
                    white_keyboard = Some(backend);
                    advanced.keyboard = Some(KeyboardKind::White);
                    advanced.keyboard_brightness = Some(level);
                    advanced.white_keyboard_max_level = Some(max_level);
                }
            }
        }
        let mut machine = detected.machine(
            energy_drv,
            battery.as_ref().map(|(feature, _)| feature.backend()),
        );
        let policy = if lenovo {
            quirks.policy(&machine)
        } else {
            Policy::default()
        };
        let peripheral_locks = if lenovo {
            PeripheralLocks::detect(
                &wmi,
                detected
                    .fn_lock_inverted
                    .filter(|_| energy_drv == DriverStatus::Ready),
                &policy,
                &mut advanced,
            )
            .await
        } else {
            PeripheralLocks::default()
        };
        machine.applied_quirks.clone_from(&policy.applied);
        if lenovo
            && machine.drivers.lenovo_wmi == DriverStatus::Ready
            && !policy.disabled.contains(&Feature::CpuOverclock)
        {
            advanced.cpu_oc = wmi
                .cpu_oc_settings(None)
                .await
                .inspect_err(|error| tracing::debug!(%error, "CPU overclock unavailable"))
                .ok();
        }
        let gpu_oc = if lenovo
            && machine.drivers.lenovo_wmi == DriverStatus::Ready
            && !policy.disabled.contains(&Feature::GpuOverclock)
        {
            gpu::NvApiGpuOc::detect(&wmi)
                .await
                .inspect_err(|error| tracing::debug!(%error,"GPU overclock unavailable"))
                .ok()
        } else {
            None
        };
        advanced.gpu_oc = gpu_oc.as_ref().map(GpuOverclockBackend::state);
        let snapshot = Snapshot {
            mock: false,
            agent_version: None,
            performance_mode: detected.mode(),
            performance_modes: detected.vendor_modes,
            battery_conservation: battery.as_ref().map(|(_, state)| *state),
            machine: Some(machine),
            conflicts: wmi.conflicts().await.ok(),
            telemetry: Default::default(),
            advanced,
            active_plugins: Vec::new(),
            extensions: None,
        };
        Ok(Self {
            gpu_oc,
            white_keyboard,
            peripheral_locks,
            wmi,
            battery: battery.map(|(feature, _)| feature),
            flip_to_start: flip_to_start.map(|(feature, _)| feature),
            instant_boot: instant_boot.is_some(),
            flip_last_read: Instant::now(),
            overdrive,
            last_display_wmi: Instant::now(),
            energy_power_settings,
            snapshot,
            notifications: None,
            policy,
            godmode: GodMode::default(),
        })
    }

    async fn refresh_cpu_oc(&mut self) {
        if let Some(state) = self
            .snapshot
            .advanced
            .cpu_oc
            .as_mut()
            .filter(|s| s.supported)
        {
            match self.wmi.cpu_oc_settings(Some(state.clone())).await {
                Ok(next) => *state = next,
                // A missing class or empty active table invalidates the cached ranges.
                Err(HalError::Unsupported) => self.snapshot.advanced.cpu_oc = None,
                Err(error) => {
                    tracing::debug!(%error, "CPU OC refresh blocked");
                    state.mode_allowed = false;
                    state.warning = Some("暂时无法读取 CPU 超频状态，已阻止写入。".into());
                }
            }
        }
    }

    fn update_display(&mut self) {
        let display = display::readings();
        self.snapshot.advanced.display = display.display;
        self.snapshot.advanced.hdr = display.hdr;
        self.snapshot.advanced.panel = display.panel;
    }

    async fn check_power_setting_write(&self) -> Result<(), HalError> {
        if power_status()?.ACLineStatus != 1 {
            return Err(HalError::RequiresAc);
        }
        self.check_tuning_conflicts_only().await
    }

    async fn check_tuning_conflicts_only(&self) -> Result<(), HalError> {
        if !self
            .wmi
            .tuning_conflicts()
            .await
            .is_ok_and(|names| names.is_empty())
        {
            return Err(HalError::Conflict);
        }
        Ok(())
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
    async fn gpu_oc_restore_requested(&mut self) -> bool {
        self.gpu_oc.is_some()
            && self
                .wmi
                .gpu_oc_restore_requested()
                .await
                .inspect_err(|error| tracing::debug!(%error,"GPU OC restore flag unavailable"))
                .unwrap_or(false)
    }

    async fn refresh_gpu_oc(&mut self, probe: bool) {
        if let Some(gpu) = self.gpu_oc.as_mut() {
            let result = gpu.refresh(&self.wmi, probe).await;
            let mut state = gpu.state();
            if let Err(error) = result {
                tracing::debug!(%error,"GPU OC refresh blocked");
                state.asleep = matches!(error, HalError::GpuAsleep);
                state.mode_allowed = false;
                state.warning = Some("暂时无法确认独显状态或驱动偏移范围，已阻止超频。".into());
            }
            self.snapshot.advanced.gpu_oc = Some(state);
        }
    }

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
                Feature::AlwaysOnUsb => state.advanced.always_on_usb = None,
                Feature::BatteryNightCharge => state.advanced.battery_night_charge = None,
                Feature::FlipToStart => state.advanced.flip_to_start = None,
                Feature::InstantBoot => state.advanced.instant_boot = None,
                Feature::CustomPower => state.advanced.custom_power = None,
                Feature::CpuOverclock => state.advanced.cpu_oc = None,
                Feature::GpuOverclock => state.advanced.gpu_oc = None,
                Feature::CustomFanCurve => {
                    if let Some(mode) = state.advanced.custom_power.as_mut() {
                        mode.firmware_fans.clear();
                        mode.fan_table = None;
                        mode.fan_full_speed = None;
                    }
                }
                Feature::GraphicsMode => {
                    state.advanced.graphics = None;
                    state.advanced.graphics_modes.clear();
                    state.advanced.graphics_requires_reboot = false;
                    state.advanced.gpu_restart_supported = false;
                }
                Feature::Hdr => state.advanced.hdr = None,
                Feature::Overdrive => state.advanced.overdrive = None,
                Feature::RestartDiscreteGpu => state.advanced.gpu_restart_supported = false,
                Feature::DisplayRefresh => state.advanced.display = None,
                Feature::ScreenBrightness => state.advanced.screen_brightness = None,
                Feature::KeyboardRgb => {
                    if state.advanced.keyboard != Some(KeyboardKind::White) {
                        state.advanced.keyboard = None;
                        state.advanced.keyboard_brightness = None;
                        state.advanced.keyboard_color = None;
                        state.advanced.keyboard_zones = None;
                    }
                }
                Feature::LogoLight => state.advanced.logo_light = None,
                Feature::FnLock => state.advanced.fn_lock = None,
                Feature::WinKeyLock => state.advanced.win_key_lock = None,
                Feature::TouchpadLock => {
                    state.advanced.touchpad_lock = None;
                    state.advanced.touchpad_lock_backend = None;
                }
                Feature::KeyboardWhite => {
                    if state.advanced.keyboard == Some(KeyboardKind::White) {
                        state.advanced.keyboard = None;
                        state.advanced.keyboard_brightness = None;
                        state.advanced.white_keyboard_max_level = None;
                    }
                }
            }
        }
        state
    }

    async fn refresh(&mut self) {
        self.refresh_cpu_oc().await;
        if let Some(gpu) = self.gpu_oc.as_mut() {
            gpu.refresh_power();
            let mut state = gpu.state();
            if let Some(prev) = self.snapshot.advanced.gpu_oc.as_ref() {
                state.warning.clone_from(&prev.warning);
                state.mode_allowed = prev.mode_allowed;
            }
            self.snapshot.advanced.gpu_oc = Some(state);
        }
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
        self.update_display();
        self.snapshot.advanced.screen_brightness = self.wmi.screen_brightness().await.ok();
        if self.last_display_wmi.elapsed() >= Duration::from_secs(30) {
            self.last_display_wmi = Instant::now();
            if let Some(control) = &self.overdrive {
                self.snapshot.advanced.overdrive = control.get_state().await.ok();
            }
            if self.snapshot.advanced.logo_light.is_some() {
                self.snapshot.advanced.logo_light = self.wmi.logo_light().await.ok();
            }
            if !self.snapshot.advanced.graphics_modes.is_empty()
                && let Ok((mode, modes)) = self.wmi.graphics_modes().await
            {
                self.snapshot.advanced.graphics = Some(mode);
                self.snapshot.advanced.graphics_modes = modes;
            }
        }
        self.refresh_peripheral_locks().await;
        self.refresh_white_backlight().await;
        let pack = read_power_settings(self.energy_power_settings).await;
        self.snapshot.advanced.battery_health = pack.health;
        self.snapshot.advanced.always_on_usb = pack.usb;
        self.snapshot.advanced.battery_night_charge = pack.night_charge;
        // Firmware policy is slow-changing and doesn't need to be queried on every telemetry refresh.
        if (self.flip_to_start.is_some() || self.instant_boot)
            && self.flip_last_read.elapsed() >= Duration::from_secs(30)
        {
            self.flip_last_read = Instant::now();
            if let Some(flip) = &self.flip_to_start {
                self.snapshot.advanced.flip_to_start = flip.get_state().await.ok();
            }
            if self.instant_boot {
                self.snapshot.advanced.instant_boot = self.wmi.instant_boot().await.ok();
            }
        }
        if self.snapshot.advanced.custom_power.is_some() {
            self.snapshot.advanced.custom_power_conflicts = self.wmi.tuning_conflicts().await.ok();
            if let Ok(power) = self.wmi.custom_power().await {
                self.snapshot.advanced.custom_power = Some(power);
            }
        }
        if was_custom && self.snapshot.performance_mode.is_some() {
            self.godmode.clear();
        }
    }

    async fn refresh_white_backlight(&mut self) {
        if let Some(backend) = self.white_keyboard
            && !self.policy.disabled.contains(&Feature::KeyboardWhite)
        {
            self.snapshot.advanced.keyboard_brightness = match backend {
                WhiteKeyboardBackend::LightingWmi => self.wmi.white_keyboard_level().await.ok(),
                WhiteKeyboardBackend::EnergyDriver => {
                    match run_blocking(|| EnergyDriver::open()?.white_keyboard()).await {
                        Ok((level, max_level)) => {
                            self.snapshot.advanced.white_keyboard_max_level = Some(max_level);
                            Some(level)
                        }
                        Err(_) => None,
                    }
                }
            };
        }
    }

    async fn refresh_peripheral_locks(&mut self) {
        self.peripheral_locks
            .read(&self.wmi, &mut self.snapshot.advanced)
            .await;
    }

    async fn refresh_rate_hotkey(&mut self) {
        self.update_display();
        if !run_blocking(legion_hal::backends::conflicts::fn_configured_disabled)
            .await
            .unwrap_or(false)
        {
            // Let the OEM handler own the key. WM_DISPLAYCHANGE will pick up a subsequent change.
            return;
        }
        if self.policy.disabled.contains(&Feature::DisplayRefresh)
            || self.check_power_setting_write().await.is_err()
        {
            return;
        }
        if let Err(error) = display::cycle_internal_refresh() {
            tracing::debug!(%error, "Fn+R refresh-rate switch rejected");
        }
        self.update_display();
    }

    async fn resume(&mut self) {
        self.refresh_peripheral_locks().await;
        let Some(limits) = self
            .godmode
            .replay(self.policy.reapply_custom_mode_on_resume)
        else {
            self.refresh().await;
            return;
        };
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
            self.godmode.clear();
        }
        self.refresh_cpu_oc().await;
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
            AdvancedAction::ScreenBrightness { .. } => Feature::ScreenBrightness,
            AdvancedAction::GraphicsMode { .. } => Feature::GraphicsMode,
            AdvancedAction::RapidCharge { .. } => Feature::BatteryConservation,
            AdvancedAction::AlwaysOnUsb { .. } => Feature::AlwaysOnUsb,
            AdvancedAction::BatteryNightCharge { .. } => Feature::BatteryNightCharge,
            AdvancedAction::FlipToStart { .. } => Feature::FlipToStart,
            AdvancedAction::InstantBoot { .. } => Feature::InstantBoot,
            AdvancedAction::LogoLight { .. } => Feature::LogoLight,
            AdvancedAction::FnLock { .. } => Feature::FnLock,
            AdvancedAction::WinKeyLock { .. } => Feature::WinKeyLock,
            AdvancedAction::TouchpadLock { .. } => Feature::TouchpadLock,
            AdvancedAction::Hdr { .. } => Feature::Hdr,
            AdvancedAction::Overdrive { .. } => Feature::Overdrive,
            AdvancedAction::RestartDiscreteGpu => Feature::RestartDiscreteGpu,
            AdvancedAction::ActivateCustomMode | AdvancedAction::PowerLimit { .. } => {
                Feature::CustomPower
            }
            AdvancedAction::SetCpuOverclock { .. }
            | AdvancedAction::SetCpuOcParam { .. }
            | AdvancedAction::ApplyCpuOcDefaults
            | AdvancedAction::ResetCpuOverclock => Feature::CpuOverclock,
            AdvancedAction::SetGpuOverclock { .. }
            | AdvancedAction::SetGpuOcOffsets { .. }
            | AdvancedAction::ApplyGpuOcDefaults
            | AdvancedAction::ResetGpuOverclock => Feature::GpuOverclock,
            AdvancedAction::FanFullSpeed { .. }
            | AdvancedAction::FanTable { .. }
            | AdvancedAction::ResetFanTable => Feature::CustomFanCurve,
            AdvancedAction::KeyboardBrightness { .. } if self.white_keyboard.is_some() => {
                Feature::KeyboardWhite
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
            AdvancedAction::AlwaysOnUsb { mode } => {
                if self.snapshot.advanced.always_on_usb.is_none() {
                    return Err(HalError::Unsupported);
                }
                self.check_power_setting_write().await?;
                let result =
                    run_blocking(move || EnergyDriver::open()?.set_always_on_usb(mode)).await;
                self.snapshot.advanced.always_on_usb = if result.is_ok() {
                    Some(mode)
                } else {
                    run_blocking(|| EnergyDriver::open()?.always_on_usb())
                        .await
                        .ok()
                };
                result
            }
            AdvancedAction::BatteryNightCharge { enabled } => {
                if self.snapshot.advanced.battery_night_charge.is_none() {
                    return Err(HalError::Unsupported);
                }
                self.check_power_setting_write().await?;
                let result =
                    run_blocking(move || EnergyDriver::open()?.set_night_charge(enabled)).await;
                self.snapshot.advanced.battery_night_charge = if result.is_ok() {
                    Some(enabled)
                } else {
                    run_blocking(|| EnergyDriver::open()?.night_charge())
                        .await
                        .ok()
                };
                result
            }
            AdvancedAction::FnLock { enabled }
            | AdvancedAction::WinKeyLock { enabled }
            | AdvancedAction::TouchpadLock { enabled } => {
                self.check_tuning_conflicts_only().await?;
                let result = match action {
                    AdvancedAction::FnLock { .. } => self.peripheral_locks.set_fn(enabled).await,
                    AdvancedAction::WinKeyLock { .. } => {
                        self.peripheral_locks.set_win(&self.wmi, enabled).await
                    }
                    AdvancedAction::TouchpadLock { .. } => {
                        self.peripheral_locks.set_touchpad(enabled).await
                    }
                    _ => unreachable!("peripheral lock action"),
                };
                self.refresh_peripheral_locks().await;
                result
            }
            AdvancedAction::LogoLight { enabled } => {
                if self.snapshot.advanced.logo_light.is_none() {
                    return Err(HalError::Unsupported);
                }
                self.check_power_setting_write().await?;
                let result = self.wmi.set_logo_light(enabled).await;
                self.snapshot.advanced.logo_light = self.wmi.logo_light().await.ok();
                result
            }
            AdvancedAction::FlipToStart { enabled } => {
                let flip = self.flip_to_start.as_ref().ok_or(HalError::Unsupported)?;
                self.check_power_setting_write().await?;
                let result = flip.set_state(enabled).await;
                self.snapshot.advanced.flip_to_start = match &result {
                    Ok(value) => Some(*value),
                    Err(_) => flip.get_state().await.ok(),
                };
                result.map(|_| ())
            }
            AdvancedAction::InstantBoot { mode } => {
                if !self.instant_boot {
                    return Err(HalError::Unsupported);
                }
                self.check_power_setting_write().await?;
                let result = self.wmi.set_instant_boot(mode).await;
                self.snapshot.advanced.instant_boot = match &result {
                    Ok(value) => Some(*value),
                    Err(_) => self.wmi.instant_boot().await.ok(),
                };
                result.map(|_| ())
            }
            AdvancedAction::Hdr { enabled } => {
                if self.snapshot.advanced.hdr.is_none() {
                    return Err(HalError::Unsupported);
                }
                self.check_power_setting_write().await?;
                let result = run_blocking(move || display::set_hdr(enabled)).await;
                self.update_display();
                result
            }
            AdvancedAction::Overdrive { enabled } => {
                let control = self.overdrive.as_ref().ok_or(HalError::Unsupported)?;
                self.check_power_setting_write().await?;
                let result = control.set_state(enabled).await;
                self.snapshot.advanced.overdrive = control.get_state().await.ok();
                result.map(|_| ())
            }
            AdvancedAction::RestartDiscreteGpu => {
                self.check_power_setting_write().await?;
                if self.snapshot.advanced.graphics_requires_reboot
                    || self.policy.disabled.contains(&Feature::GraphicsMode)
                    || !matches!(
                        self.wmi.graphics_modes().await?.0,
                        GraphicsMode::Hybrid | GraphicsMode::HybridAuto
                    )
                {
                    return Err(HalError::Conflict);
                }
                run_blocking(gpu::restart).await
            }
            AdvancedAction::RefreshRate { hz } => {
                self.check_power_setting_write().await?;
                let result = run_blocking(move || display::set_refresh_rate(hz)).await;
                self.update_display();
                result
            }
            AdvancedAction::ScreenBrightness { percent } => {
                self.check_power_setting_write().await?;
                let result = self.wmi.set_screen_brightness(percent).await;
                self.snapshot.advanced.screen_brightness = self.wmi.screen_brightness().await.ok();
                result
            }
            AdvancedAction::GraphicsMode { mode } => {
                if !self.snapshot.advanced.graphics_modes.contains(&mode) {
                    return Err(HalError::Unsupported);
                }
                self.check_power_setting_write().await?;
                if self.snapshot.advanced.graphics_requires_reboot && mode.is_extended() {
                    return Err(HalError::Conflict);
                }
                let result = self.wmi.set_graphics_mode(mode).await;
                if let Ok(reboot) = result.as_ref() {
                    self.snapshot.advanced.graphics_requires_reboot |= *reboot;
                }
                if let Ok((current, modes)) = self.wmi.graphics_modes().await {
                    self.snapshot.advanced.graphics = Some(current);
                    self.snapshot.advanced.graphics_modes = modes;
                }
                result.map(|_| ())
            }
            action @ (AdvancedAction::ActivateCustomMode
            | AdvancedAction::PowerLimit { .. }
            | AdvancedAction::FanFullSpeed { .. }
            | AdvancedAction::FanTable { .. }
            | AdvancedAction::ResetFanTable) => {
                if self.policy.disabled.contains(&Feature::CustomPower)
                    || self.snapshot.advanced.custom_power.is_none()
                {
                    return Err(HalError::Unsupported);
                }
                let conflicts = self.wmi.tuning_conflicts().await;
                self.snapshot.advanced.custom_power_conflicts = conflicts.as_ref().ok().cloned();
                if !conflicts.is_ok_and(|names| names.is_empty()) {
                    return Err(HalError::Conflict);
                }
                let result = self.godmode.apply(&self.wmi, action).await;
                self.snapshot.advanced.custom_power = self.wmi.custom_power().await.ok();
                self.snapshot.performance_mode = self.wmi.performance().await.ok().flatten();
                self.refresh_cpu_oc().await;
                result
            }
            action @ (AdvancedAction::SetCpuOverclock { .. }
            | AdvancedAction::SetCpuOcParam { .. }
            | AdvancedAction::ApplyCpuOcDefaults
            | AdvancedAction::ResetCpuOverclock) => {
                if !self
                    .snapshot
                    .machine
                    .as_ref()
                    .is_some_and(|machine| machine.drivers.lenovo_wmi == DriverStatus::Ready)
                {
                    return Err(HalError::AccessDenied);
                }
                let state = self
                    .snapshot
                    .advanced
                    .cpu_oc
                    .as_mut()
                    .filter(|state| state.supported)
                    .ok_or(HalError::Unsupported)?;
                self.wmi.apply_cpu_oc(state, action).await
            }
            action @ (AdvancedAction::SetGpuOverclock { .. }
            | AdvancedAction::SetGpuOcOffsets { .. }
            | AdvancedAction::ApplyGpuOcDefaults
            | AdvancedAction::ResetGpuOverclock) => {
                if !self
                    .snapshot
                    .machine
                    .as_ref()
                    .is_some_and(|machine| machine.drivers.lenovo_wmi == DriverStatus::Ready)
                {
                    return Err(HalError::AccessDenied);
                }
                let gpu = self.gpu_oc.as_mut().ok_or(HalError::Unsupported)?;
                let result = gpu.apply(&self.wmi, action).await;
                self.snapshot.advanced.gpu_oc = Some(gpu.state());
                result
            }
            action @ (AdvancedAction::KeyboardColor { .. }
            | AdvancedAction::KeyboardZones { .. }) => {
                if self.snapshot.advanced.keyboard != Some(KeyboardKind::FourZone) {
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
                match self.white_keyboard {
                    Some(WhiteKeyboardBackend::LightingWmi) => {
                        self.wmi.set_white_keyboard(level).await?;
                    }
                    Some(WhiteKeyboardBackend::EnergyDriver) => {
                        run_blocking(move || EnergyDriver::open()?.set_white_keyboard(level))
                            .await?;
                    }
                    None => {
                        let colors = self.snapshot.advanced.keyboard_zones;
                        run_blocking(move || keyboard::set_brightness(level, colors)).await?;
                    }
                }
                self.snapshot.advanced.keyboard_brightness = Some(level);
                Ok(())
            }
        }
    }
}

#[derive(Default)]
struct PowerSettings {
    health: Option<BatteryHealth>,
    usb: Option<AlwaysOnUsbMode>,
    night_charge: Option<bool>,
}

async fn read_power_settings(energy_available: bool) -> PowerSettings {
    tokio::task::spawn_blocking(move || {
        let mut state = PowerSettings {
            health: battery_pack::read(),
            ..Default::default()
        };
        if energy_available && let Ok(driver) = EnergyDriver::open() {
            state.usb = driver.always_on_usb().ok();
            state.night_charge = driver.night_charge().ok();
            if let Some(extended) = driver.battery_information() {
                let health = state.health.get_or_insert_with(BatteryHealth::default);
                health.temp_deci_c = extended.temp_deci_c;
                health.manufacture_date = extended.manufacture_date;
                health.first_use_date = extended.first_use_date;
            }
        }
        state
    })
    .await
    .unwrap_or_default()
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

async fn run_blocking<T: Send + 'static>(
    call: impl FnOnce() -> Result<T, HalError> + Send + 'static,
) -> Result<T, HalError> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(|error| HalError::Backend(error.to_string()))?
}
