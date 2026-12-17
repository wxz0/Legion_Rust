use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::LazyLock};

use crate::game_scheduler::{DiscoveredGame, GameSource};

/// Matches known auxiliary executables by filename, including when given a full path.
pub fn is_auxiliary_executable(path: &str) -> bool {
    static AUXILIARY: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)^(?:",
            r".*(?:launcher|installer)(?:[._ -].+)?",
            r"|setup|unins[0-9]+",
            r"|(?:unity)?crash(?:handler|reporter|reportclient)|crashpad_handler",
            r"|easyanticheat(?:_eos)?|eaclaunch|beservice|rainbowsix(?:helper|_(?:be|eac))",
            r")(?:[._ -]?(?:x86|x64|win32|win64|32|64))?(?:-shipping)?\.exe$",
        ))
        .expect("valid auxiliary executable pattern")
    });
    let filename = path.rsplit(['\\', '/']).next().unwrap_or(path);
    AUXILIARY.is_match(filename)
}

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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_slots: Vec<String>,
    pub approved_permissions: Vec<String>,
    pub sources: BTreeMap<Source, bool>,
    pub approved_roots: BTreeMap<Source, Vec<String>>,
    pub rejected_roots: BTreeMap<Source, Vec<String>>,
    pub custom_directories: Vec<CustomDirectory>,
    pub scan_on_open: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_unsigned: bool,
}

impl Settings {
    pub fn effective_kind(&self) -> &str {
        if self.kind.is_empty() {
            "game_discovery"
        } else {
            self.kind.as_str()
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct InstalledPlugin {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub version: String,
    #[serde(default)]
    pub trust_tier: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub ui_slots: Vec<String>,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct LocalPlugins {
    pub allowed: bool,
    pub items: Vec<LocalPlugin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installed: Vec<InstalledPlugin>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LocalPlugin {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub version: String,
    pub permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_slots: Vec<String>,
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

#[cfg(test)]
mod tests {
    use super::is_auxiliary_executable;

    #[test]
    fn filters_auxiliary_executables_without_matching_game_directories_or_titles() {
        for path in [
            r"D:\Steam\Wallpaper Engine\launcher.exe",
            "D:/Steam/Wallpaper Engine/INSTALLER.EXE",
            "rEPO/UnityCrashHandler64.exe",
            "CrashReportClient-Win64-Shipping.exe",
            "RainbowSixLauncher.exe",
            "RainbowSixHelper.exe",
            "RainbowSix_BE.exe",
            "RainbowSix_EAC.exe",
            "sen_launcher.exe",
            "TheDivision2Launcher.exe",
            "EACLaunch.exe",
            "Setup_x64.exe",
            "unins000.exe",
        ] {
            assert!(is_auxiliary_executable(path), "{path}");
        }
        for path in [
            r"D:\Launcher\HuntGame.exe",
            "D:/Installer/REPO.exe",
            "RainbowSix.exe",
            "TheDivision2.exe",
            "wallpaper32.exe",
            "wallpaper64.exe",
            "CrashBandicoot.exe",
            "LauncherGame.exe",
            "installer.exe.bak",
        ] {
            assert!(!is_auxiliary_executable(path), "{path}");
        }
    }
}
