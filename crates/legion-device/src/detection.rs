use legion_common::{
    BiosVersion, DriverHealth, DriverStatus, FeatureBackend, MachineInformation, PerformanceMode,
};
use legion_hal::{
    BASIC_MODES,
    backends::wmi::{ComputerIdentity, FirmwareProbe, WmiHandle},
};

use crate::cache::{self, Fingerprint};

pub(crate) struct Detection {
    pub lenovo: bool,
    pub fn_lock_inverted: Option<bool>,
    pub vendor_modes: Vec<PerformanceMode>,
    model: Option<String>,
    machine_type: Option<String>,
    bios_version: Option<BiosVersion>,
    firmware: FirmwareProbe,
}

impl Detection {
    pub fn mode(&self) -> Option<PerformanceMode> {
        self.firmware.mode.filter(|_| self.lenovo)
    }

    pub fn machine(
        &self,
        energy_drv: DriverStatus,
        battery_backend: Option<FeatureBackend>,
    ) -> MachineInformation {
        MachineInformation {
            model: self.model.clone(),
            machine_type: self.machine_type.clone(),
            bios_version: self.bios_version.clone(),
            drivers: DriverHealth {
                lenovo_wmi: self.firmware.health,
                energy_drv,
            },
            firmware_feature_mask: self.firmware.feature_mask,
            firmware_capabilities: self.firmware.capabilities.clone(),
            battery_backend,
            firmware_profile_cached: self.firmware.feature_mask_cached,
            applied_quirks: Vec::new(),
        }
    }
}

pub(crate) async fn probe(
    wmi: &WmiHandle,
    identity: Result<ComputerIdentity, legion_common::HalError>,
    use_cache: bool,
) -> Detection {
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
    let cached = cache
        .as_ref()
        .and_then(|(path, fingerprint)| cache::load(path, fingerprint))
        .unwrap_or_default();
    let firmware = wmi
        .probe(cached.feature_mask, cached.capabilities)
        .await
        .unwrap_or_else(|error| FirmwareProbe {
            health: DriverStatus::from(&error),
            ..FirmwareProbe::default()
        });
    if !firmware.feature_mask_cached
        && (firmware.feature_mask.is_some() || !firmware.capabilities.is_empty())
        && let Some((path, fingerprint)) = cache
        && let Err(error) = cache::save(
            &path,
            fingerprint,
            cache::Profile {
                feature_mask: firmware.feature_mask,
                capabilities: firmware.capabilities.clone(),
            },
        )
    {
        tracing::debug!(%error, "could not save firmware profile");
    }
    let vendor_modes = if lenovo {
        supported_modes(&firmware)
    } else {
        Vec::new()
    };
    let fn_lock_inverted = identity.as_ref().filter(|_| lenovo).and_then(|id| {
        id.system_family
            .as_deref()
            .and_then(fn_lock_polarity)
            .or_else(|| id.model.as_deref().and_then(fn_lock_polarity))
    });
    Detection {
        lenovo,
        fn_lock_inverted,
        vendor_modes,
        model: identity.and_then(|id| id.system_family.or(id.model)),
        machine_type,
        bios_version,
        firmware,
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

fn fn_lock_polarity(model: &str) -> Option<bool> {
    let name = model.trim().to_ascii_lowercase();
    let family = name.strip_prefix("lenovo ").unwrap_or(&name);
    if family.starts_with("legion") || family == "loq" || family.starts_with("loq ") {
        Some(false)
    } else if ["ideapad", "thinkbook", "yoga"]
        .iter()
        .any(|known| family.starts_with(known))
    {
        Some(true)
    } else {
        // Unknown family means unknown polarity. Don't guess based on vendor alone.
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fn_lock_family_polarity_is_not_guessed_from_a_machine_type() {
        assert_eq!(fn_lock_polarity("Legion R9000P ARX8"), Some(false));
        assert_eq!(fn_lock_polarity("Lenovo LOQ 15"), Some(false));
        assert_eq!(fn_lock_polarity("Lenovo IdeaPad Pro"), Some(true));
        assert_eq!(fn_lock_polarity("82WM"), None);
    }
}
