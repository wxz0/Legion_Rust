use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{PowerSetting, validate_fan_table};

pub const MAX_GAME_PROFILES: usize = 64;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct GameSchedulerConfig {
    pub enabled: bool,
    pub restore_delay_seconds: u32,
    pub pause_on_manual_mode_change: bool,
    pub block_performance_on_battery: bool,
    pub excluded_executables: Vec<String>,
    pub popup: GamePopupConfig,
    pub detection: GameDetectionConfig,
    pub default_profile: GameProfileSpec,
    pub profiles: Vec<GameProfile>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignored_discoveries: Vec<GameMatchTarget>,
}

impl Default for GameSchedulerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            restore_delay_seconds: 8,
            pause_on_manual_mode_change: true,
            block_performance_on_battery: true,
            excluded_executables: Vec::new(),
            popup: GamePopupConfig::default(),
            detection: GameDetectionConfig::default(),
            default_profile: GameProfileSpec::default(),
            profiles: Vec::new(),
            ignored_discoveries: Vec::new(),
        }
    }
}

impl GameSchedulerConfig {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.profiles.len() > MAX_GAME_PROFILES || self.excluded_executables.len() > 256 {
            return Err("too many game profiles or excluded executables");
        }
        if self.restore_delay_seconds > 120
            || !(2..=15).contains(&self.popup.duration_seconds)
            || !(500..=60_000).contains(&self.detection.poll_interval_ms)
        {
            return Err("invalid scheduler delay, popup duration, or detection interval");
        }
        if !self
            .excluded_executables
            .iter()
            .all(|name| valid_executable(name))
        {
            return Err("invalid excluded executable");
        }
        if !self.ignored_discoveries.iter().all(GameMatchTarget::valid) {
            return Err("invalid ignored game match target");
        }
        self.default_profile.validate()?;
        let mut ids = BTreeSet::new();
        let mut targets = BTreeSet::new();
        for profile in &self.profiles {
            if !ids.insert(profile.id.to_ascii_lowercase())
                || !targets.insert(profile.match_target.normalized())
            {
                return Err("duplicate game profile id or match target");
            }
            profile.validate(&self.default_profile)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct GamePopupConfig {
    pub enabled: bool,
    pub duration_seconds: u32,
    pub notify_on_restore: bool,
}

impl Default for GamePopupConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            duration_seconds: 4,
            notify_on_restore: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct GameDetectionConfig {
    pub use_game_config_store: bool,
    pub use_discrete_gpu_processes: bool,
    pub poll_interval_ms: u32,
}

impl Default for GameDetectionConfig {
    fn default() -> Self {
        Self {
            use_game_config_store: true,
            use_discrete_gpu_processes: false,
            poll_interval_ms: 1500,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct GameProfile {
    pub id: String,
    pub name: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
    pub match_target: GameMatchTarget,
    #[serde(flatten)]
    pub overrides: GameProfileOverride,
}

impl GameProfile {
    pub fn validate(&self, defaults: &GameProfileSpec) -> Result<(), &'static str> {
        if self.id.is_empty()
            || self.id.len() > 64
            || !self
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err("invalid game profile id");
        }
        if self.name.trim().is_empty()
            || self.name.len() > 256
            || self.name.chars().any(char::is_control)
        {
            return Err("invalid game profile name");
        }
        if !self.match_target.valid() {
            return Err("invalid game match target");
        }
        defaults.with_override(&self.overrides).validate()
    }
}

fn enabled() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum GameMatchTarget {
    Executable(String),
    FullPath(String),
}

impl GameMatchTarget {
    pub fn same_target(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
            && self.normalized() == other.normalized()
    }

    fn valid(&self) -> bool {
        match self {
            Self::Executable(name) => valid_executable(name),
            Self::FullPath(path) => {
                let path = path.replace('/', "\\");
                let bytes = path.as_bytes();
                bytes.len() <= 1024
                    && bytes.len() > 3
                    && bytes[0].is_ascii_alphabetic()
                    && bytes[1..3] == *b":\\"
                    && path[3..].split('\\').all(valid_component)
                    && path.to_ascii_lowercase().ends_with(".exe")
            }
        }
    }

    fn normalized(&self) -> String {
        match self {
            Self::Executable(value) => value.to_lowercase(),
            Self::FullPath(value) => value.replace('/', "\\").to_lowercase(),
        }
    }

    pub fn matches(&self, executable: &str, full_path: Option<&str>) -> bool {
        let candidate = match self {
            Self::Executable(_) => executable.to_lowercase(),
            Self::FullPath(_) => match full_path {
                Some(path) => path.replace('/', "\\").to_lowercase(),
                None => return false,
            },
        };
        self.normalized() == candidate
    }
}

fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.ends_with([' ', '.'])
        && !value.contains(['<', '>', ':', '"', '|', '?', '*', '/', '\\'])
        && !value.chars().any(char::is_control)
}

fn valid_executable(name: &str) -> bool {
    name.len() > 4
        && name.len() <= 255
        && valid_component(name)
        && name.to_ascii_lowercase().ends_with(".exe")
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct GameProfileSpec {
    pub target_mode: GameTargetMode,
    pub battery_fallback: BatteryGamePolicy,
    pub memory_cleanup: MemoryCleanupMode,
    pub memory_cleanup_min_percent: u8,
    pub fn_lock: TriStateAction,
    pub touchpad_lock: TriStateAction,
    pub win_key_lock: TriStateAction,
}

impl GameProfileSpec {
    pub fn with_override(&self, overrides: &GameProfileOverride) -> Self {
        Self {
            target_mode: overrides
                .target_mode
                .clone()
                .unwrap_or_else(|| self.target_mode.clone()),
            battery_fallback: overrides.battery_fallback.unwrap_or(self.battery_fallback),
            memory_cleanup: overrides.memory_cleanup.unwrap_or(self.memory_cleanup),
            memory_cleanup_min_percent: overrides
                .memory_cleanup_min_percent
                .unwrap_or(self.memory_cleanup_min_percent),
            fn_lock: overrides.fn_lock.unwrap_or(self.fn_lock),
            touchpad_lock: overrides.touchpad_lock.unwrap_or(self.touchpad_lock),
            win_key_lock: overrides.win_key_lock.unwrap_or(self.win_key_lock),
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.memory_cleanup_min_percent > 100 {
            return Err("memory cleanup threshold must be between 0 and 100 percent");
        }
        if let GameTargetMode::Custom(profile) = &self.target_mode {
            let mut limits = BTreeSet::new();
            if !profile
                .power_limits
                .iter()
                .all(|setting| limits.insert(setting.limit as u8))
            {
                return Err("duplicate custom power limit");
            }
            if let GameFanStrategy::Table { levels } = &profile.fan_strategy {
                validate_fan_table(levels).map_err(|_| "invalid game fan table")?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct GameProfileOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_mode: Option<GameTargetMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_fallback: Option<BatteryGamePolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_cleanup: Option<MemoryCleanupMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_cleanup_min_percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fn_lock: Option<TriStateAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub touchpad_lock: Option<TriStateAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub win_key_lock: Option<TriStateAction>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GameTargetMode {
    #[default]
    KeepCurrent,
    Balanced,
    Performance,
    Custom(CustomThermalProfile),
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct CustomThermalProfile {
    pub power_limits: Vec<PowerSetting>,
    pub fan_strategy: GameFanStrategy,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GameFanStrategy {
    #[default]
    FirmwareDefault,
    FullSpeed,
    Table {
        levels: [u16; 10],
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryGamePolicy {
    #[default]
    SkipModeSwitch,
    Balanced,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryCleanupMode {
    Disabled,
    #[default]
    WorkingSetOnly,
    WorkingSetAndStandby,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TriStateAction {
    #[default]
    Keep,
    Enable,
    Disable,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct GameSchedulerStatus {
    pub enabled: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    pub phase: GameSchedulerPhase,
    pub active_games: Vec<ActiveGameSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_profile_name: Option<String>,
    pub power_blocked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_memory_reclaimed_mb: Option<u32>,
    pub config_revision: u32,
    pub recent_events: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GameSchedulerPhase {
    #[default]
    Disabled,
    Idle,
    Active,
    RestorePending {
        remaining_secs: u32,
    },
    PausedByUser,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ActiveGameSummary {
    pub display_name: String,
    pub executable: String,
    pub source: GameSource,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DiscoveredGame {
    pub display_name: String,
    pub executable: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_path: Option<String>,
    pub source: GameSource,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GameSource {
    Profile,
    GameConfigStore,
    DiscreteGpu,
    Plugin {
        plugin_id: String,
        provider_id: String,
        provider_label: String,
    },
}

impl GameSource {
    pub fn plugin(
        plugin_id: impl Into<String>,
        provider_id: impl Into<String>,
        provider_label: impl Into<String>,
    ) -> Self {
        Self::Plugin {
            plugin_id: plugin_id.into(),
            provider_id: provider_id.into(),
            provider_label: provider_label.into(),
        }
    }

    pub fn is_plugin(&self) -> bool {
        matches!(self, Self::Plugin { .. })
    }
}
