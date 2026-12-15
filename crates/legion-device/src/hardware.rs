use legion_common::{
    BiosVersion, DriverHealth, DriverStatus, HalError, MachineInformation, PerformanceMode,
    Snapshot,
};
use legion_hal::{
    BASIC_MODES, Hardware,
    backends::{
        energy_drv::EnergyDriver,
        power::power_status,
        wmi::{FirmwareProbe, WmiHandle},
    },
};

use crate::features::{CompositeFeature, EnergyConservation, HardwareFeature};

pub struct WindowsHardware {
    wmi: WmiHandle,
    battery: Option<CompositeFeature<bool>>,
    snapshot: Snapshot,
}

impl WindowsHardware {
    pub async fn detect() -> Result<Self, HalError> {
        let wmi = WmiHandle::start().await?;
        let (identity, firmware, energy_health) = tokio::join!(
            wmi.identify(),
            wmi.probe(),
            tokio::task::spawn_blocking(EnergyDriver::health),
        );
        let identity = identity
            .inspect_err(|error| tracing::warn!(%error, "machine identification unavailable"))
            .ok();
        let firmware = firmware.unwrap_or_else(|error| FirmwareProbe {
            health: DriverStatus::from(&error),
            ..FirmwareProbe::default()
        });
        let lenovo = identity
            .as_ref()
            .is_some_and(|id| id.manufacturer.eq_ignore_ascii_case("Lenovo"));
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
        let machine = MachineInformation {
            model: identity
                .as_ref()
                .and_then(|id| id.system_family.clone().or_else(|| id.model.clone())),
            machine_type: identity
                .as_ref()
                .and_then(|id| id.model.as_deref())
                .and_then(machine_type),
            bios_version: identity.and_then(|id| id.bios_version.map(BiosVersion::parse)),
            drivers: DriverHealth {
                lenovo_wmi: firmware.health,
                energy_drv,
            },
            firmware_feature_mask: firmware.feature_mask,
            battery_backend: battery.as_ref().map(|(feature, _)| feature.backend()),
        };
        let snapshot = Snapshot {
            mock: false,
            performance_mode: firmware.mode.filter(|_| lenovo),
            performance_modes: vendor_modes,
            battery_conservation: battery.as_ref().map(|(_, state)| *state),
            machine: Some(machine),
            conflicts: wmi.conflicts().await.ok(),
            telemetry: Default::default(),
        };
        Ok(Self {
            wmi,
            battery: battery.map(|(feature, _)| feature),
            snapshot,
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
    fn snapshot(&self) -> Snapshot {
        self.snapshot.clone()
    }

    async fn refresh(&mut self) {
        self.snapshot.conflicts = self.wmi.conflicts().await.ok();
        if !self.snapshot.performance_modes.is_empty() || self.snapshot.performance_mode.is_some() {
            self.snapshot.performance_mode = self.wmi.performance().await.ok().flatten();
        }
        if let Some(battery) = &self.battery {
            self.snapshot.battery_conservation = battery.get_state().await.ok();
        }
    }

    async fn set_performance(&mut self, mode: PerformanceMode) -> Result<(), HalError> {
        if !self.snapshot.performance_modes.contains(&mode) {
            return Err(HalError::Unsupported);
        }
        self.check_conflicts().await?;
        if mode == PerformanceMode::Performance && power_status()?.ACLineStatus != 1 {
            return Err(HalError::RequiresAc);
        }
        let result = self.wmi.set_performance(mode).await;
        self.snapshot.performance_mode = match &result {
            Ok(()) => Some(mode),
            Err(_) => self.wmi.performance().await.ok().flatten(),
        };
        result
    }

    async fn set_battery_conservation(&mut self, enabled: bool) -> Result<(), HalError> {
        self.check_conflicts().await?;
        let battery = self.battery.as_ref().ok_or(HalError::Unsupported)?;
        match battery.set_state(enabled).await {
            Ok(state) => {
                self.snapshot.battery_conservation = Some(state);
                Ok(())
            }
            Err(error) => {
                self.snapshot.battery_conservation = battery.get_state().await.ok();
                Err(error)
            }
        }
    }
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
