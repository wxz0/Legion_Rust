use serde::{Deserialize, Serialize};

mod automation;
pub use automation::{AutomationConfig, AutomationRule};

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
    #[serde(default)]
    pub advanced: AdvancedState,
    #[serde(default)]
    pub active_plugins: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Extensions>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Extensions {
    #[serde(default)]
    pub automation_revision: u32,
    pub automation: Vec<AutomationRule>,
    pub plugins: Option<Vec<PluginInfo>>,
    pub plugin_log: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PluginInfo {
    pub id: String,
    pub enabled: bool,
    pub can_enable: bool,
    pub permissions: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Telemetry {
    pub cpu_percent: Option<u8>,
    pub cpu_celsius: Option<i32>,
    pub cpu_mhz: Option<u32>,
    pub gpu_celsius: Option<i32>,
    pub gpu_percent: Option<u8>,
    pub gpu_mhz: Option<u32>,
    pub fan1_rpm: Option<u32>,
    pub fan2_rpm: Option<u32>,
    pub battery_percent: Option<u8>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct AdvancedState {
    pub display: Option<DisplayState>,
    pub graphics: Option<GraphicsMode>,
    pub custom_power: Option<CustomPower>,
    pub keyboard: Option<KeyboardKind>,
    pub keyboard_color: Option<Color>,
    pub keyboard_brightness: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyboard_zones: Option<[Color; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rapid_charge: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DisplayState {
    pub refresh_hz: u32,
    pub rates_hz: Vec<u32>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsMode {
    Hybrid,
    Discrete,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyboardKind {
    FourZone,
    Spectrum,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerLimit {
    CpuPl1,
    CpuPl2,
    GpuTgp,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PowerSetting {
    pub limit: PowerLimit,
    pub watts: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PowerPreset {
    pub device: String,
    pub name: String,
    pub limits: Vec<PowerSetting>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerVersion {
    V1,
    V2,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CustomPower {
    pub version: ControllerVersion,
    pub active: bool,
    pub limits: Vec<LimitState>,
    pub firmware_fans: Vec<FirmwareFan>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LimitState {
    pub limit: PowerLimit,
    pub watts: u32,
    pub min_watts: u32,
    pub max_watts: u32,
    pub step_watts: u32,
    pub default_watts: u32,
}

impl LimitState {
    pub fn accepts(&self, watts: u32) -> bool {
        self.step_watts > 0
            && (self.min_watts..=self.max_watts).contains(&watts)
            && (watts - self.min_watts).is_multiple_of(self.step_watts)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FirmwareFan {
    pub fan: u16,
    pub sensor: u32,
    pub temperatures: Vec<u16>,
    pub speeds: Vec<u16>,
    pub min_speed: u16,
    pub max_speed: u16,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AdvancedAction {
    RefreshRate { hz: u32 },
    GraphicsMode { mode: GraphicsMode },
    ActivateCustomMode,
    PowerLimit { limit: PowerLimit, watts: u32 },
    KeyboardColor { color: Color },
    KeyboardZones { colors: [Color; 4] },
    KeyboardBrightness { level: u8 },
    RapidCharge { enabled: bool },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HardwareEvent {
    PowerSourceChanged,
    Suspend,
    Resume,
    ThermalModeChanged,
    DisplayChanged,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Startup,
    Suspend,
    Resume,
    OnAc,
    OnBattery,
    ThermalModeChanged,
    DisplayChanged,
    Temperature,
    GameStarted,
    GameStopped,
}

impl Trigger {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::Suspend => "suspend",
            Self::Resume => "resume",
            Self::OnAc => "on_ac",
            Self::OnBattery => "on_battery",
            Self::ThermalModeChanged => "thermal_mode_changed",
            Self::DisplayChanged => "display_changed",
            Self::Temperature => "temperature",
            Self::GameStarted => "game_started",
            Self::GameStopped => "game_stopped",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ControlAction {
    Performance { mode: PerformanceMode },
    Conservation { enabled: bool },
    Device { command: AdvancedAction },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MachineInformation {
    pub model: Option<String>,
    pub machine_type: Option<String>,
    pub bios_version: Option<BiosVersion>,
    pub drivers: DriverHealth,
    pub firmware_feature_mask: Option<u32>,
    pub battery_backend: Option<FeatureBackend>,
    #[serde(default)]
    pub firmware_profile_cached: bool,
    #[serde(default)]
    pub applied_quirks: Vec<String>,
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
        let without_suffix = text.trim_end_matches(|c: char| c.is_ascii_uppercase());
        let family = without_suffix.trim_end_matches(|c: char| c.is_ascii_digit());
        let (prefix, version) = match without_suffix[family.len()..].parse() {
            Ok(number) if Self::valid_prefix(family) => (Some(family.into()), Some(number)),
            _ => (None, None),
        };
        Self {
            raw,
            prefix,
            version,
        }
    }

    pub fn valid_prefix(prefix: &str) -> bool {
        let bytes = prefix.as_bytes();
        (2..=12).contains(&bytes.len())
            && bytes.first().is_some_and(u8::is_ascii_uppercase)
            && bytes.last().is_some_and(u8::is_ascii_uppercase)
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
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
    #[error("the requested value is outside the active hardware range")]
    InvalidValue,
    #[error("a higher-priority control source currently holds this resource")]
    ControlLease,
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

        let bios = BiosVersion::parse("J2CN48WW".into());
        assert_eq!(bios.prefix.as_deref(), Some("J2CN"));
        assert_eq!(bios.version, Some(48));

        let bios = BiosVersion::parse("1.32".into());
        assert_eq!(bios.raw, "1.32");
        assert_eq!(bios.version, None);
    }
}
