//! Shared domain models, device snapshots, capability types, and pure validators.

pub mod game_scheduler;
pub mod overlay;
pub mod plugin_discovery;
pub mod plugin_ui;

use serde::{Deserialize, Serialize};

mod automation;
mod host_settings;
pub use automation::{AutomationConfig, AutomationRule};
pub use host_settings::{
    AgentAutostartBlocker, ConflictSuite, ConflictSuiteStatus, HostSettings, LenovoStartupItem,
};

#[cfg(windows)]
pub const SHOW_DASHBOARD_MESSAGE: &str = "LegionRust.ShowDashboard";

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_settings: Option<HostSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_scheduler: Option<game_scheduler::GameSchedulerStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<overlay::OverlayStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugin_ui: Vec<plugin_ui::UiContribution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_profiles: Option<PowerProfiles>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub power_profile_apply_failed: bool,
    /// Lenovo power plans present on this computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub power_plans: Vec<PowerPlan>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PluginInfo {
    pub id: String,
    pub enabled: bool,
    pub can_enable: bool,
    pub permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_tier: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_power_mw: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_vram_percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_vram_used_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_vram_total_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_used_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_total_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mhz: Option<u32>,
    pub fan1_rpm: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motherboard_celsius: Option<i32>,
    pub fan2_rpm: Option<u32>,
    pub battery_percent: Option<u8>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct AdvancedState {
    pub display: Option<DisplayState>,
    pub graphics: Option<GraphicsMode>,
    pub custom_power: Option<CustomPower>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_oc: Option<CpuOverclockState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_oc: Option<GpuOverclockState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_power_conflicts: Option<Vec<String>>,
    pub keyboard: Option<KeyboardKind>,
    pub keyboard_color: Option<Color>,
    pub keyboard_brightness: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub white_keyboard_max_level: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyboard_zones: Option<[Color; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rapid_charge: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_health: Option<BatteryHealth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_brightness: Option<ScreenBrightness>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always_on_usb: Option<AlwaysOnUsbMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_night_charge: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flip_to_start: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instant_boot: Option<InstantBootMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_light: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fn_lock: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub win_key_lock: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touchpad_lock: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touchpad_lock_backend: Option<FeatureBackend>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overdrive: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub graphics_modes: Vec<GraphicsMode>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub graphics_requires_reboot: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gpu_restart_supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discrete_gpu: Option<DiscreteGpu>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DiscreteGpu {
    pub state: GpuRuntimeState,
    /// None means the driver could not enumerate processes, not that no processes are running.
    pub processes: Option<Vec<GpuProcess>>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct GpuProcess {
    pub pid: u32,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuRuntimeState {
    MonitorConnected,
    Active,
    Inactive,
    PoweredOff,
    Unavailable,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct BatteryHealth {
    pub designed_mwh: Option<u32>,
    pub full_charge_mwh: Option<u32>,
    pub cycle_count: Option<u32>,
    /// Positive when charging, negative when discharging. `None` if unknown.
    pub rate_mw: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_deci_c: Option<i16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manufacture_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_use_date: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AlwaysOnUsbMode {
    Off,
    OnWhenSleeping,
    OnAlways,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstantBootMode {
    Off,
    AcAdapter,
    UsbPowerDelivery,
    AcAdapterAndUsbPowerDelivery,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DisplayState {
    pub refresh_hz: u32,
    pub rates_hz: Vec<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ScreenBrightness {
    pub percent: u8,
    pub levels: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsMode {
    Hybrid,
    Discrete,
    #[serde(rename = "hybrid_igpu_only", alias = "hybrid_i_gpu_only")]
    HybridIGpuOnly,
    HybridAuto,
}

impl GraphicsMode {
    pub const fn is_extended(self) -> bool {
        matches!(self, Self::HybridIGpuOnly | Self::HybridAuto)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyboardKind {
    FourZone,
    Spectrum,
    White,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerLimit {
    CpuPl1,
    CpuPl2,
    GpuTgp,
    CpuPeak,
    CpuCrossLoad,
    CpuTempLimit,
    GpuBoost,
    GpuTempLimit,
    GpuTppOffset,
    GpuToCpuBoost,
}

impl PowerLimit {
    pub const ALL: [Self; 10] = [
        Self::CpuPl1,
        Self::CpuPl2,
        Self::GpuTgp,
        Self::CpuPeak,
        Self::CpuCrossLoad,
        Self::CpuTempLimit,
        Self::GpuBoost,
        Self::GpuTempLimit,
        Self::GpuTppOffset,
        Self::GpuToCpuBoost,
    ];

    pub const fn is_legacy(self) -> bool {
        matches!(self, Self::CpuPl1 | Self::CpuPl2 | Self::GpuTgp)
    }

    pub const fn is_temperature(self) -> bool {
        matches!(self, Self::CpuTempLimit | Self::GpuTempLimit)
    }

    pub const fn unit(self) -> &'static str {
        if self.is_temperature() { "°C" } else { "W" }
    }

    /// Whether the setting belongs to the graphics card group in the UI.
    pub const fn is_gpu(self) -> bool {
        matches!(
            self,
            Self::GpuTgp
                | Self::GpuBoost
                | Self::GpuTempLimit
                | Self::GpuTppOffset
                | Self::GpuToCpuBoost
        )
    }

    /// Short, unabbreviated name shown inside its 处理器 / 显卡 group.
    pub const fn name(self) -> &'static str {
        match self {
            Self::CpuPl1 => "持续功耗上限",
            Self::CpuPl2 => "短时加速功耗上限",
            Self::CpuPeak => "瞬时峰值功耗上限",
            Self::CpuCrossLoad => "与显卡同时满载时的功耗上限",
            Self::CpuTempLimit | Self::GpuTempLimit => "温度上限",
            Self::GpuTgp => "基础功耗上限",
            Self::GpuBoost => "动态加速功耗",
            Self::GpuToCpuBoost => "处理器动态功耗加成上限",
            Self::GpuTppOffset => "插电时处理器功耗目标",
        }
    }

    /// Labels used by the automation and game scheduler editors.
    pub const fn label(self) -> &'static str {
        match self {
            Self::CpuPl1 => "CPU PL1",
            Self::CpuPl2 => "CPU PL2",
            Self::GpuTgp => "GPU cTGP",
            Self::CpuPeak => "CPU Peak",
            Self::CpuCrossLoad => "CPU Cross-Load",
            Self::CpuTempLimit => "CPU",
            Self::GpuBoost => "GPU Dynamic Boost",
            Self::GpuTempLimit => "GPU",
            Self::GpuTppOffset => "GPU TPP Offset",
            Self::GpuToCpuBoost => "GPU-to-CPU Boost",
        }
    }

    /// Plain-language help shown from the "?" next to the setting.
    pub const fn description(self) -> &'static str {
        match self {
            Self::CpuPl1 => {
                "长时间满载时，处理器允许持续使用的功耗上限（Intel 称为 PL1）。调高可能提升持续性能，同时增加发热。"
            }
            Self::CpuPl2 => {
                "短时高负载下，处理器允许使用的功耗上限（Intel 称为 PL2）。持续时间由设备和固件决定。不能低于持续功耗上限。"
            }
            Self::CpuPeak => {
                "极短时间内处理器能达到的最大功耗，用来保护供电。不能低于短时加速功耗上限，一般不需要修改。"
            }
            Self::CpuCrossLoad => {
                "处理器和显卡同时满载时（例如玩游戏），处理器最多使用的功耗。调低可以把更多散热留给显卡。"
            }
            Self::CpuTempLimit => {
                "处理器达到这个温度后会自动降频保护。调低会更凉更安静，但满载性能会下降。"
            }
            Self::GpuTgp => {
                "显卡的基础持续功耗上限（可配置总图形功耗，cTGP），不含动态加速功耗。调高可能提升游戏性能，同时增加发热。"
            }
            Self::GpuBoost => {
                "根据负载及功耗预算，显卡可从处理器侧动态借用的最大额外功耗（NVIDIA Dynamic Boost）。"
            }
            Self::GpuToCpuBoost => {
                "根据负载及功耗预算，处理器可从显卡侧动态借用的最大额外功耗（GPU-to-CPU Dynamic Boost）。"
            }
            Self::GpuTppOffset => {
                "接通电源时，用于触发显卡动态功耗调整的处理器功耗阈值（TPP）。它会影响处理器与显卡之间的功耗分配。"
            }
            Self::GpuTempLimit => {
                "显卡达到这个温度后会自动降频保护。调低会更凉更安静，但满载性能会下降。"
            }
        }
    }
}

pub const MIN_FAN_TABLE: [u16; 10] = [1, 1, 1, 1, 1, 1, 1, 1, 3, 5];
pub const DEFAULT_FAN_TABLE: [u16; 10] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
pub const MAX_FAN_LEVEL: u16 = 10;

pub fn validate_fan_table(levels: &[u16; 10]) -> Result<(), HalError> {
    if levels
        .iter()
        .zip(MIN_FAN_TABLE)
        .all(|(&value, min)| (min..=MAX_FAN_LEVEL).contains(&value))
        && levels.windows(2).all(|pair| pair[0] <= pair[1])
    {
        Ok(())
    } else {
        Err(HalError::InvalidValue)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PowerSetting {
    pub limit: PowerLimit,
    pub watts: u32,
}

/// Legacy desktop-only preset record. No longer read by the UI; kept so the old registry value
/// still deserializes for anyone inspecting it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PowerPreset {
    pub device: String,
    pub name: String,
    pub limits: Vec<PowerSetting>,
}

pub const DEFAULT_POWER_PROFILE_ID: &str = "default";
pub const DEFAULT_POWER_PROFILE_NAME: &str = "默认配置";
pub const MAX_POWER_PROFILES: usize = 16;
pub const MAX_POWER_PROFILE_NAME_CHARS: usize = 32;

/// A named Custom-mode configuration owned by the Agent: power limits, fan and power plan.
/// Limits that are not stored fall back to the firmware's Extreme-mode value.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct PowerProfile {
    pub id: String,
    pub name: String,
    pub limits: Vec<PowerSetting>,
    pub fan: ProfileFan,
    pub power_plan: PowerPlan,
}

/// Fields of a profile to replace on save; `None` keeps the stored value.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ProfileChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<Vec<PowerSetting>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fan: Option<ProfileFan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_plan: Option<PowerPlan>,
}

/// Fan behaviour of a Custom-mode profile.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProfileFan {
    /// The firmware's own curve (written as the identity table, full speed off).
    #[default]
    FirmwareDefault,
    FullSpeed,
    /// One level (1–10) per firmware temperature point, never decreasing.
    Table {
        levels: [u16; 10],
    },
}

impl ProfileFan {
    pub fn validate(&self) -> Result<(), HalError> {
        match self {
            Self::Table { levels } => validate_fan_table(levels),
            _ => Ok(()),
        }
    }

    /// `(table, full_speed)` written to the firmware.
    pub const fn target(&self) -> ([u16; 10], bool) {
        match self {
            Self::FirmwareDefault => (DEFAULT_FAN_TABLE, false),
            Self::FullSpeed => (DEFAULT_FAN_TABLE, true),
            Self::Table { levels } => (*levels, false),
        }
    }
}

/// Windows power plan selected together with a thermal mode. Only Lenovo's three
/// preinstalled plans are offered.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerPlan {
    Keep,
    Quiet,
    Balanced,
    #[default]
    Performance,
}

impl PowerPlan {
    pub const LENOVO: [Self; 3] = [Self::Quiet, Self::Balanced, Self::Performance];

    pub const fn guid(self) -> Option<&'static str> {
        match self {
            Self::Keep => None,
            Self::Quiet => Some("16edbccd-dee9-4ec4-ace5-2f0b5f2a8975"),
            Self::Balanced => Some("85d583c5-cf2e-4197-80fd-3789a227a72c"),
            Self::Performance => Some("52521609-efc9-4268-b9ba-67dea73f18b2"),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Keep => "不切换",
            Self::Quiet => "安静模式",
            Self::Balanced => "均衡模式",
            Self::Performance => "野兽模式",
        }
    }

    /// The plan Lenovo pairs with an official thermal mode.
    pub const fn for_mode(mode: PerformanceMode) -> Self {
        match mode {
            PerformanceMode::Quiet => Self::Quiet,
            PerformanceMode::Balanced => Self::Balanced,
            PerformanceMode::Performance => Self::Performance,
        }
    }
}

/// All power profiles plus the one written whenever Custom mode is entered.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct PowerProfiles {
    pub active: String,
    pub profiles: Vec<PowerProfile>,
    /// Next durable ID for a user-created profile, including after deletions.
    pub next_profile_id: u64,
    /// Switching to Quiet / Balanced / Performance also selects Lenovo's matching power plan.
    pub link_power_plans: bool,
}

impl Default for PowerProfiles {
    fn default() -> Self {
        Self {
            active: DEFAULT_POWER_PROFILE_ID.into(),
            profiles: vec![PowerProfile {
                id: DEFAULT_POWER_PROFILE_ID.into(),
                name: DEFAULT_POWER_PROFILE_NAME.into(),
                ..PowerProfile::default()
            }],
            next_profile_id: 1,
            link_power_plans: true,
        }
    }
}

impl PowerProfiles {
    /// Repairs a loaded value so the default profile exists, ids are unique and the active
    /// profile points at an existing entry.
    pub fn normalized(mut self) -> Self {
        let mut seen = std::collections::BTreeSet::new();
        self.profiles.retain(|profile| {
            !profile.id.is_empty()
                && is_valid_profile_name(&profile.name)
                && seen.insert(profile.id.clone())
        });
        self.profiles.truncate(MAX_POWER_PROFILES);
        match self
            .profiles
            .iter()
            .position(|profile| profile.id == DEFAULT_POWER_PROFILE_ID)
        {
            Some(0) => {}
            Some(index) => {
                let default = self.profiles.remove(index);
                self.profiles.insert(0, default);
            }
            None => {
                self.profiles.truncate(MAX_POWER_PROFILES - 1);
                self.profiles
                    .insert(0, PowerProfiles::default().profiles.remove(0));
            }
        }
        if self.find(&self.active).is_none() {
            self.active = DEFAULT_POWER_PROFILE_ID.into();
        }
        self
    }

    pub fn find(&self, id: &str) -> Option<&PowerProfile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }

    /// The profile used when Custom mode is entered.
    pub fn active_profile(&self) -> Option<&PowerProfile> {
        self.find(&self.active)
            .or_else(|| self.find(DEFAULT_POWER_PROFILE_ID))
    }

    /// `None` follows the active profile; an unknown (deleted) id falls back to it as well.
    pub fn resolve_id(&self, id: Option<&str>) -> Option<&PowerProfile> {
        id.and_then(|id| self.find(id))
            .or_else(|| self.active_profile())
    }
}

pub fn is_valid_profile_name(name: &str) -> bool {
    let count = name.chars().count();
    name.trim() == name
        && (1..=MAX_POWER_PROFILE_NAME_CHARS).contains(&count)
        && !name.chars().any(char::is_control)
}

/// One resolved value of a profile against the current firmware ranges.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResolvedLimit {
    pub setting: PowerSetting,
    /// The stored value no longer fit the firmware range and was moved to the nearest one.
    pub adjusted: bool,
    /// The value came from the profile rather than the Extreme-mode seed.
    pub stored: bool,
}

/// Every limit the firmware exposes, taken from `profile` when stored and valid, otherwise
/// from the Extreme-mode seed, always moved onto a value the firmware accepts.
pub fn resolve_power_profile(
    profile: Option<&PowerProfile>,
    limits: &[LimitState],
) -> Vec<ResolvedLimit> {
    limits
        .iter()
        .map(|state| {
            let stored = profile.and_then(|profile| {
                profile
                    .limits
                    .iter()
                    .find(|setting| setting.limit == state.limit)
            });
            let wanted = stored.map_or_else(|| state.seed_watts(), |setting| setting.watts);
            let watts = state.nearest(wanted);
            ResolvedLimit {
                setting: PowerSetting {
                    limit: state.limit,
                    watts,
                },
                adjusted: stored.is_some() && watts != wanted,
                stored: stored.is_some(),
            }
        })
        .collect()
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fan_full_speed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fan_table: Option<[u16; 10]>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CpuOcParam {
    pub tune_id: u32,
    pub mode: u8,
    pub name: String,
    pub unit: String,
    pub value: u32,
    pub min: u32,
    pub max: u32,
    pub step: u32,
    pub default_value: u32,
    pub oc_default: u32,
    pub scale: u32,
    pub oc_order: u32,
    pub noc_order: u32,
    pub negative_display: bool,
}

/// The WMI transport is UInt32 even on BIOSes carrying IEEE 754 bit patterns.
/// Keep these fields lossless and separate from editable, decoded parameters.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct CpuOcFirmwareRow {
    pub active: bool,
    #[serde(rename = "mode")]
    pub mode: u8,
    pub cpu_type: u8,
    #[serde(rename = "Tuneid")]
    pub tune_id: u32,
    pub min_value: u32,
    pub max_value: u32,
    pub default_value: u32,
    #[serde(rename = "OCValue")]
    pub oc_value: u32,
    pub interval: u32,
    pub scale_value: u32,
    #[serde(rename = "OCOrderid")]
    pub oc_order: u32,
    #[serde(rename = "NOCOrderid")]
    pub noc_order: u32,
}

impl CpuOcFirmwareRow {
    /// AMD transports these PBO ranges as raw IEEE 754 bits. A decoded
    /// preset is neither a current value nor evidence of an editable grid.
    pub fn amd_pbo_values(&self) -> Option<[f32; 4]> {
        if !self.active
            || self.cpu_type != 1
            || !matches!(self.tune_id, 0x414d4401..=0x414d4403)
            || self.scale_value != 1.0f32.to_bits()
        {
            return None;
        }
        let values = [
            self.min_value,
            self.max_value,
            self.default_value,
            self.oc_value,
        ]
        .map(f32::from_bits);
        let [min, max, default, preset] = values;
        (values.iter().all(|v| v.is_normal() || *v == 0.0)
            && min < max
            && (min..=max).contains(&default)
            && (min..=max).contains(&preset))
        .then_some(values)
    }

    pub fn label(&self) -> (String, &'static str) {
        match self.tune_id {
            0x414d4401 => ("PBO 倍率".into(), "x"),
            0x414d4402 => ("最大加速频率偏移".into(), "MHz"),
            0x414d4403 => ("全核 Curve Optimizer".into(), "档"),
            id => (format!("TuneID {id:#010X}"), ""),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct CpuOcMode {
    pub mode: u32,
    pub feature_id: u32,
    pub capability: Option<u32>,
    pub oc_type: Option<u32>,
    pub firmware_open: Option<bool>,
    pub feature_value: Option<u32>,
}

impl CpuOcMode {
    pub fn feature_id(mode: u32) -> Option<u32> {
        if !matches!(mode, 1 | 2 | 3 | 0xe0 | 0xff) {
            return None;
        }
        Some(0x0108_0000 | (mode << 8))
    }

    /// Legion Zone v3 uses bit 0 only on OC entries (bits 3..5 == 2).
    pub fn decode(mode: u32, capability: Option<u32>, feature_value: Option<u32>) -> Option<Self> {
        let oc = capability.filter(|cap| (cap >> 3) & 7 == 2);
        Some(Self {
            mode,
            feature_id: Self::feature_id(mode)?,
            capability,
            oc_type: oc.map(|cap| (cap >> 6) & 15),
            firmware_open: capability.map(|cap| oc.is_some() && cap & 1 != 0),
            feature_value,
        })
    }

    // The notebook client skips zero and tests > 16. Only accept the
    // 0x1x status family for hardware decisions, never a raw 0/1 payload.
    pub fn switch_status(&self) -> Option<bool> {
        Self::decode_status(self.feature_value?)
    }

    pub fn decode_status(value: u32) -> Option<bool> {
        oc_switch_status(value)
    }
}

fn oc_switch_status(value: u32) -> Option<bool> {
    (0x10..=0x1f).contains(&value).then_some(value > 0x10)
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct CpuOcFirmware {
    pub lz_version: Option<u32>,
    pub modes: Vec<CpuOcMode>,
    pub bios_support: Option<u32>,
    pub cpu_support: Option<u32>,
    pub bios_mode: Option<u32>,
    pub smart_fan_mode: Option<u32>,
    pub ac_fit: Option<u32>,
    pub restore_requested: Option<bool>,
    pub feature_value: Option<u32>,
    pub has_setter: bool,
    pub interval_description: Option<String>,
    pub rows: Vec<CpuOcFirmwareRow>,
}

impl CpuOcFirmware {
    pub fn current_mode(&self) -> Option<&CpuOcMode> {
        let mode = self.smart_fan_mode?;
        self.modes.iter().find(|entry| entry.mode == mode)
    }

    pub fn support_confirmed(&self) -> bool {
        self.bios_support == Some(1)
            && self.cpu_support == Some(1)
            && self.lz_version.is_some_and(|version| version >= 3)
            && self.current_mode().is_some_and(|mode| {
                mode.firmware_open == Some(true)
                    && mode.oc_type.is_some_and(|kind| kind > 1)
                    && matches!(mode.mode, 3 | 255)
                    && mode.switch_status().is_some()
            })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct CpuOverclockState {
    /// The tab can be shown. Firmware consent and a validated grid are checked separately.
    pub supported: bool,
    /// Independent of the writable grid, user intent and per-mode readback.
    #[serde(default)]
    pub hardware_supported: Option<bool>,
    #[serde(default)]
    pub firmware_open: Option<bool>,
    /// Firmware-reported OC state. None for an absent, zero or pending readback.
    #[serde(default)]
    pub effective: Option<bool>,
    pub bios_oc_enabled: bool,
    pub mode_allowed: bool,
    pub enabled: bool,
    pub ac_fit: bool,
    pub reboot_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(default)]
    pub params: Vec<CpuOcParam>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<CpuOcFirmware>,
}

impl CpuOverclockState {
    pub fn invalidate_readback(&mut self) {
        self.mode_allowed = false;
        self.firmware_open = None;
        self.effective = None;
        self.enabled = false;
        if let Some(fw) = self.firmware.as_mut() {
            fw.feature_value = None;
            fw.smart_fan_mode = None;
            fw.modes.clear();
        }
        self.warning = Some("暂时无法读取 CPU 超频状态，已阻止写入。".into());
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuOcBoundsSource {
    #[default]
    FirmwareTable,
    NvApiClamped,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct GpuOverclockState {
    pub supported: bool,
    pub mode_allowed: bool,
    /// Rust's manual control intent. Never infer ownership from an external offset.
    pub enabled: bool,
    /// Legacy projection of effective == Some(true).
    pub active: bool,
    /// Confirmed driver offsets. None until a successful read or verified write.
    #[serde(default)]
    pub effective: Option<bool>,
    #[serde(default)]
    pub firmware_feature_id: Option<u32>,
    #[serde(default)]
    pub firmware_value: Option<u32>,
    pub paused: bool,
    pub ac_fit: bool,
    pub asleep: bool,
    pub source: GpuOcBoundsSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub core_offset_mhz: i32,
    pub core_min_mhz: i32,
    pub core_max_mhz: i32,
    pub core_step_mhz: u32,
    pub core_default_oc_mhz: i32,
    pub mem_offset_mhz: i32,
    pub mem_min_mhz: i32,
    pub mem_max_mhz: i32,
    pub mem_step_mhz: u32,
    pub mem_default_oc_mhz: i32,
}

impl GpuOverclockState {
    pub fn firmware_enabled(&self) -> Option<bool> {
        oc_switch_status(self.firmware_value?)
    }

    pub fn record_offsets(&mut self, [core, mem]: [i32; 2]) {
        self.core_offset_mhz = core;
        self.mem_offset_mhz = mem;
        self.active = core != 0 || mem != 0;
        self.effective = Some(self.active);
    }

    pub fn invalidate_offsets(&mut self) {
        self.effective = None;
        self.active = false;
    }

    /// A single switch. A firmware-only indication is provisional.
    pub fn switch_checked(&self) -> bool {
        self.effective
            .filter(|_| !self.asleep)
            .or_else(|| self.firmware_enabled())
            .unwrap_or(false)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LimitState {
    pub limit: PowerLimit,
    pub watts: u32,
    pub min_watts: u32,
    pub max_watts: u32,
    pub step_watts: u32,
    pub default_watts: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<u32>,
    /// The firmware's Extreme-mode value, the starting point for new power profiles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extreme_watts: Option<u32>,
}

impl LimitState {
    pub fn accepts(&self, watts: u32) -> bool {
        (self.min_watts..=self.max_watts).contains(&watts)
            && if self.step_watts == 0 {
                self.steps.contains(&watts)
            } else {
                (watts - self.min_watts).is_multiple_of(self.step_watts)
            }
    }

    /// The accepted value closest to `watts` (ties round down).
    pub fn nearest(&self, watts: u32) -> u32 {
        if self.step_watts == 0 {
            return self
                .steps
                .iter()
                .copied()
                .min_by_key(|step| (step.abs_diff(watts), *step))
                .unwrap_or(self.watts);
        }
        let step = self.step_watts;
        let highest = self.max_watts - (self.max_watts - self.min_watts) % step;
        let clamped = watts.clamp(self.min_watts, highest);
        let below = self.min_watts + (clamped - self.min_watts) / step * step;
        let above = (below + step).min(highest);
        if above - clamped < clamped - below {
            above
        } else {
            below
        }
    }

    /// Initial value for a new profile: Extreme mode when known, else the Custom default.
    pub fn seed_watts(&self) -> u32 {
        self.nearest(self.extreme_watts.unwrap_or(self.default_watts))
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
    ScreenBrightness { percent: u8 },
    GraphicsMode { mode: GraphicsMode },
    ActivateCustomMode,
    FanFullSpeed { enabled: bool },
    FanTable { levels: [u16; 10] },
    ResetFanTable,
    PowerLimit { limit: PowerLimit, watts: u32 },
    KeyboardColor { color: Color },
    KeyboardZones { colors: [Color; 4] },
    KeyboardBrightness { level: u8 },
    RapidCharge { enabled: bool },
    AlwaysOnUsb { mode: AlwaysOnUsbMode },
    BatteryNightCharge { enabled: bool },
    FlipToStart { enabled: bool },
    InstantBoot { mode: InstantBootMode },
    LogoLight { enabled: bool },
    FnLock { enabled: bool },
    WinKeyLock { enabled: bool },
    TouchpadLock { enabled: bool },
    Hdr { enabled: bool },
    Overdrive { enabled: bool },
    RestartDiscreteGpu,
    SetCpuOverclock { enabled: bool },
    SetCpuOcParam { tune_id: u32, value: u32 },
    ApplyCpuOcDefaults,
    ResetCpuOverclock,
    SetGpuOverclock { enabled: bool },
    SetGpuOcOffsets { core_mhz: i32, mem_mhz: i32 },
    ApplyGpuOcDefaults,
    ResetGpuOverclock,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HardwareEvent {
    PowerSourceChanged,
    Suspend,
    Resume,
    ThermalModeChanged,
    DisplayChanged,
    PeripheralLocksChanged,
    WhiteBacklightChanged,
    UtilityHotkey,
    RefreshRateHotkey,
}

impl AdvancedAction {
    pub const fn is_cpu_oc(&self) -> bool {
        matches!(
            self,
            Self::SetCpuOverclock { .. }
                | Self::SetCpuOcParam { .. }
                | Self::ApplyCpuOcDefaults
                | Self::ResetCpuOverclock
        )
    }

    pub const fn is_gpu_oc(&self) -> bool {
        matches!(
            self,
            Self::SetGpuOverclock { .. }
                | Self::SetGpuOcOffsets { .. }
                | Self::ApplyGpuOcDefaults
                | Self::ResetGpuOverclock
        )
    }

    pub const fn is_display_extension(&self) -> bool {
        match self {
            Self::GraphicsMode { mode } => mode.is_extended(),
            Self::LogoLight { .. }
            | Self::Hdr { .. }
            | Self::Overdrive { .. }
            | Self::RestartDiscreteGpu => true,
            _ => false,
        }
    }

    pub const fn is_peripheral_lock(&self) -> bool {
        matches!(
            self,
            Self::FnLock { .. } | Self::WinKeyLock { .. } | Self::TouchpadLock { .. }
        )
    }

    pub const fn is_power_setting(&self) -> bool {
        matches!(
            self,
            Self::AlwaysOnUsb { .. }
                | Self::BatteryNightCharge { .. }
                | Self::FlipToStart { .. }
                | Self::InstantBoot { .. }
        )
    }
    pub const fn is_legacy(&self) -> bool {
        if self.is_display_extension() || self.is_peripheral_lock() {
            return false;
        }
        match self {
            Self::PowerLimit { limit, .. } => limit.is_legacy(),
            Self::FanFullSpeed { .. }
            | Self::FanTable { .. }
            | Self::ResetFanTable
            | Self::AlwaysOnUsb { .. }
            | Self::BatteryNightCharge { .. }
            | Self::FlipToStart { .. }
            | Self::InstantBoot { .. }
            | Self::LogoLight { .. } => false,
            _ => true,
        }
    }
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub firmware_capabilities: Vec<u32>,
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
    LenovoWmi,
    Uefi,
    EnergyDrv,
    PrecisionTouchpad,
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
    #[error("discrete GPU is asleep or its power state is unknown")]
    GpuAsleep,
    #[error("unsupported hardware feature")]
    Unsupported,
    #[error("hardware access denied")]
    AccessDenied,
    #[error("this operation requires AC power")]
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
    fn gpu_switch_prefers_verified_offsets_and_only_falls_back_to_known_firmware_values() {
        for (value, firmware) in [
            (0, None),
            (1, None),
            (16, Some(false)),
            (17, Some(true)),
            (18, Some(true)),
            (32, None),
        ] {
            let mut gpu = GpuOverclockState {
                enabled: true,
                firmware_value: Some(value),
                ..Default::default()
            };
            assert_eq!(gpu.firmware_enabled(), firmware);
            assert_eq!(gpu.switch_checked(), firmware.unwrap_or(false));
            assert_eq!(gpu.effective, None);
            gpu.record_offsets([0, 0]);
            assert!(!gpu.switch_checked());
            assert_eq!(gpu.effective, Some(false));
            gpu.enabled = false;
            for offsets in [[0, 200], [150, 0], [-5, 0]] {
                gpu.record_offsets(offsets);
                assert!(gpu.switch_checked() && gpu.active && !gpu.enabled);
            }
            gpu.invalidate_offsets();
            assert!(!gpu.active && gpu.effective.is_none());
            assert_eq!(gpu.switch_checked(), firmware.unwrap_or(false));
        }
    }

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

    fn range(limit: PowerLimit, min: u32, max: u32, step: u32, steps: Vec<u32>) -> LimitState {
        LimitState {
            limit,
            watts: min,
            min_watts: min,
            max_watts: max,
            step_watts: step,
            default_watts: min,
            steps,
            extreme_watts: None,
        }
    }

    #[test]
    fn nearest_stays_on_the_firmware_grid() {
        let stepped = range(PowerLimit::CpuPl1, 20, 73, 5, vec![]);
        assert_eq!(stepped.nearest(0), 20);
        assert_eq!(stepped.nearest(52), 50);
        assert_eq!(stepped.nearest(53), 55);
        assert_eq!(
            stepped.nearest(72),
            70,
            "73 is not reachable with 5 W steps"
        );
        assert_eq!(stepped.nearest(999), 70);
        let discrete = range(PowerLimit::GpuBoost, 0, 25, 0, vec![0, 5, 15, 25]);
        assert_eq!(discrete.nearest(20), 15, "ties round down");
        assert_eq!(discrete.nearest(21), 25);
    }

    #[test]
    fn profiles_resolve_stored_values_seeds_and_out_of_range_adjustments() {
        let mut pl1 = range(PowerLimit::CpuPl1, 20, 70, 5, vec![]);
        pl1.extreme_watts = Some(65);
        let pl2 = range(PowerLimit::CpuPl2, 40, 120, 5, vec![]);
        let profile = PowerProfile {
            id: "x".into(),
            name: "x".into(),
            limits: vec![PowerSetting {
                limit: PowerLimit::CpuPl2,
                watts: 200,
            }],
            ..PowerProfile::default()
        };
        let resolved = resolve_power_profile(Some(&profile), &[pl1, pl2]);
        assert_eq!(resolved[0].setting.watts, 65);
        assert!(!resolved[0].stored && !resolved[0].adjusted);
        assert_eq!(resolved[1].setting.watts, 120);
        assert!(resolved[1].stored && resolved[1].adjusted);
    }

    #[test]
    fn normalized_profiles_keep_the_default_first_and_a_valid_active_id() {
        let profiles = PowerProfiles {
            active: "missing".into(),
            profiles: vec![
                PowerProfile {
                    id: "a".into(),
                    name: "A".into(),
                    limits: vec![],
                    ..PowerProfile::default()
                },
                PowerProfile {
                    id: "a".into(),
                    name: "dup".into(),
                    limits: vec![],
                    ..PowerProfile::default()
                },
                PowerProfile {
                    id: "b".into(),
                    name: " bad".into(),
                    limits: vec![],
                    ..PowerProfile::default()
                },
            ],
            ..PowerProfiles::default()
        }
        .normalized();
        let ids: Vec<_> = profiles.profiles.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, [DEFAULT_POWER_PROFILE_ID, "a"]);
        assert_eq!(profiles.active, DEFAULT_POWER_PROFILE_ID);
        assert_eq!(
            profiles.resolve_id(Some("gone")).unwrap().id,
            DEFAULT_POWER_PROFILE_ID
        );
        assert_eq!(profiles.resolve_id(Some("a")).unwrap().id, "a");
    }
}
