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
}
