use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictSuite {
    Vantage,
    LegionZone,
    LegionSpace,
    FnKeys,
}

impl ConflictSuite {
    pub const ALL: [Self; 4] = [
        Self::Vantage,
        Self::LegionZone,
        Self::LegionSpace,
        Self::FnKeys,
    ];

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Vantage => "Lenovo Vantage",
            Self::LegionZone => "Legion Zone",
            Self::LegionSpace => "Legion Space",
            Self::FnKeys => "联想官方 Fn 热键",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ConflictSuiteStatus {
    pub suite: ConflictSuite,
    pub display_name: String,
    pub running_services: Vec<String>,
    pub running_processes: Vec<String>,
    pub installed: bool,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paused_services: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct HostSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lenovo_startup: Option<Vec<LenovoStartupItem>>,
    #[serde(default)]
    pub conflict_suites: Vec<ConflictSuiteStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_autostart: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_autostart_blocker: Option<AgentAutostartBlocker>,
    #[serde(default)]
    pub tray_available: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentAutostartBlocker {
    NotInstalled,
    UnsafeInstall,
    InstallPathUnavailable,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LenovoStartupItem {
    pub label: String,
    pub enabled: bool,
    pub paused_by_us: bool,
}
