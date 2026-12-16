use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::game_scheduler::{DiscoveredGame, GameSource};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Steam,
    Epic,
    Ea,
    Ubisoft,
    CustomDir,
}

impl Source {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Steam => "steam",
            Self::Epic => "epic",
            Self::Ea => "ea",
            Self::Ubisoft => "ubisoft",
            Self::CustomDir => "custom_dir",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub revision: u32,
    pub enabled: bool,
    pub version: Option<String>,
    pub approved_permissions: Vec<String>,
    pub sources: BTreeMap<Source, bool>,
    pub approved_roots: BTreeMap<Source, Vec<String>>,
    pub rejected_roots: BTreeMap<Source, Vec<String>>,
    pub custom_directories: Vec<CustomDirectory>,
    pub scan_on_open: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_unsigned: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct LocalPlugins {
    pub allowed: bool,
    pub items: Vec<LocalPlugin>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LocalPlugin {
    pub id: String,
    pub version: String,
    pub permissions: Vec<String>,
    pub fingerprint: Option<String>,
    pub file_count: usize,
    pub enabled: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CustomDirectory {
    pub path: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PendingPath {
    pub plugin_id: String,
    pub source: Source,
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SourceError {
    pub plugin_id: String,
    pub source: Source,
    pub message: String,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ScanResult {
    pub candidates: Vec<Candidate>,
    pub pending_paths: Vec<PendingPath>,
    pub errors: Vec<SourceError>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Candidate {
    pub game: DiscoveredGame,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_sources: Vec<GameSource>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegisteredInstall {
    pub id: String,
    pub directory: String,
    pub executable: Option<String>,
}
