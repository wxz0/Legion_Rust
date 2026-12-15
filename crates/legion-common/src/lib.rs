use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PerformanceMode {
    Quiet,
    #[default]
    Balanced,
    Performance,
}

impl std::str::FromStr for PerformanceMode {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "quiet" => Ok(Self::Quiet),
            "balanced" => Ok(Self::Balanced),
            "performance" => Ok(Self::Performance),
            _ => Err("expected quiet, balanced, or performance"),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Snapshot {
    pub mock: bool,
    pub performance_mode: Option<PerformanceMode>,
    #[serde(default)]
    pub performance_modes: Vec<PerformanceMode>,
    #[serde(default)]
    pub battery_conservation: Option<bool>,
    #[serde(default)]
    pub machine: Option<MachineInformation>,
    #[serde(default)]
    pub conflicts: Option<Vec<String>>,
    #[serde(default)]
    pub telemetry: Telemetry,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Telemetry {
    pub cpu_percent: Option<u8>,
    pub gpu_celsius: Option<i32>,
    pub battery_percent: Option<u8>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MachineInformation {
    pub model: Option<String>,
    pub machine_type: Option<String>,
    pub bios_version: Option<BiosVersion>,
    pub drivers: DriverHealth,
    pub firmware_feature_mask: Option<u32>,
    pub battery_backend: Option<FeatureBackend>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BiosVersion {
    pub raw: String,
    pub prefix: Option<String>,
    pub version: Option<u32>,
}

impl BiosVersion {
    pub fn parse(raw: String) -> Self {
        let text = raw.trim();
        let prefix_len = text.bytes().take_while(u8::is_ascii_uppercase).count();
        let rest = &text[prefix_len..];
        let digit_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        let (prefix, version) = match rest[..digit_len].parse() {
            Ok(number) if prefix_len > 0 => (Some(text[..prefix_len].into()), Some(number)),
            _ => (None, None),
        };
        Self {
            raw,
            prefix,
            version,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DriverHealth {
    pub lenovo_wmi: DriverStatus,
    pub energy_drv: DriverStatus,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverStatus {
    Ready,
    Unavailable,
    AccessDenied,
    Failed,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureBackend {
    EnergyDrv,
}

impl From<&HalError> for DriverStatus {
    fn from(error: &HalError) -> Self {
        match error {
            HalError::Unsupported => Self::Unavailable,
            HalError::AccessDenied => Self::AccessDenied,
            _ => Self::Failed,
        }
    }
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum HalError {
    #[error("unsupported hardware feature")]
    Unsupported,
    #[error("hardware access denied")]
    AccessDenied,
    #[error("performance mode requires AC power")]
    RequiresAc,
    #[error("another Lenovo controller may be active")]
    Conflict,
    #[error("hardware operation failed: {0}")]
    Backend(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_legion_bios_and_preserves_unknown_format() {
        let bios = BiosVersion::parse("LPCN65WW".into());
        assert_eq!(bios.prefix.as_deref(), Some("LPCN"));
        assert_eq!(bios.version, Some(65));

        let bios = BiosVersion::parse("1.32".into());
        assert_eq!(bios.raw, "1.32");
        assert_eq!(bios.version, None);
    }
}
