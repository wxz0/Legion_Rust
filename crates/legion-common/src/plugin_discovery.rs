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

pub const MAX_PROVIDER_ID_LEN: usize = 32;
pub const MAX_PROVIDERS_PER_PLUGIN: usize = 16;
pub const MAX_HINT_VALUES: usize = 16;
pub const MAX_HINT_PATH_LEN: usize = 256;
pub const MAX_HINT_VALUE_LEN: usize = 128;

const DENIED_REGISTRY_SUBSTRINGS: &[&str] = &[
    "currentversion\\run",
    "currentversion\\policies",
    "currentversion\\winlogon",
    "currentversion\\explorer\\runmru",
    "currentversion\\internet settings",
    "image file execution options",
    "systemcertificates",
    "protected storage",
    "windows defender",
    "google\\chrome",
    "microsoft\\edge",
    "mozilla\\firefox",
    "simontatham\\putty",
];

const DENIED_REGISTRY_SEGMENTS: &[&str] = &[
    "classes",
    "policies",
    "winlogon",
    "cryptography",
    "credentials",
    "identitycrl",
    "openssh",
    "putty",
    "keepass",
    "1password",
    "bitwarden",
    "lastpass",
    "dashlane",
    "nordpass",
    "enpass",
    "chromium",
    "brave",
    "opera",
    "vivaldi",
];

pub fn validate_registry_hint(hint: &RegistryHint) -> Result<(), &'static str> {
    let path = hint.normalized_path();
    if path.is_empty()
        || path.len() > MAX_HINT_PATH_LEN
        || path.chars().any(char::is_control)
        || path.contains('\0')
    {
        return Err("invalid registry path");
    }
    let segments = path.split('\\').collect::<Vec<_>>();
    if segments
        .iter()
        .any(|segment| segment.is_empty() || *segment == "." || *segment == "..")
    {
        return Err("registry path contains invalid segment");
    }
    if segments.len() < 2 || !segments[0].eq_ignore_ascii_case("software") {
        return Err("registry path must reside under Software\\<subkey>");
    }
    if segments.len() == 2 && segments[1].eq_ignore_ascii_case("wow6432node") {
        return Err("registry path must specify a subkey under WOW6432Node");
    }
    let lowered = path.to_ascii_lowercase();
    if DENIED_REGISTRY_SUBSTRINGS
        .iter()
        .any(|denied| lowered.contains(denied))
    {
        return Err("registry path targets a restricted Windows subtree");
    }
    if segments.iter().skip(1).any(|segment| {
        DENIED_REGISTRY_SEGMENTS
            .iter()
            .any(|denied| segment.eq_ignore_ascii_case(denied))
    }) {
        return Err("registry path targets a restricted segment");
    }
    if hint.values.is_empty() || hint.values.len() > MAX_HINT_VALUES {
        return Err("registry hint must declare between 1 and 16 value names");
    }
    for value in &hint.values {
        if value.is_empty()
            || value.len() > MAX_HINT_VALUE_LEN
            || value.chars().any(char::is_control)
            || value.contains('\0')
        {
            return Err("invalid registry value name");
        }
    }
    Ok(())
}

pub fn valid_provider_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PROVIDER_ID_LEN
        && value.as_bytes()[0].is_ascii_lowercase()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum RegistryHive {
    #[serde(rename = "HKCU", alias = "hkcu")]
    Hkcu,
    #[serde(rename = "HKLM", alias = "hklm")]
    Hklm,
}

impl RegistryHive {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hkcu => "HKCU",
            Self::Hklm => "HKLM",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "HKCU" => Some(Self::Hkcu),
            "HKLM" => Some(Self::Hklm),
            _ => None,
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum RegistryWow64 {
    #[default]
    Default,
    View32,
    View64,
    Both,
}

impl RegistryWow64 {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::View32 => "view32",
            Self::View64 => "view64",
            Self::Both => "both",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "" | "default" => Some(Self::Default),
            "view32" | "32" => Some(Self::View32),
            "view64" | "64" => Some(Self::View64),
            "both" => Some(Self::Both),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryHint {
    pub hive: RegistryHive,
    pub path: String,
    #[serde(default)]
    pub values: Vec<String>,
    #[serde(default)]
    pub wow64: RegistryWow64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub enumerate_subkeys: bool,
}

impl RegistryHint {
    pub fn normalized_path(&self) -> String {
        self.path
            .trim()
            .replace('/', "\\")
            .trim_matches('\\')
            .to_owned()
    }

    pub fn canonical_key(&self) -> String {
        let mut values = self
            .values
            .iter()
            .map(|value| value.trim().to_ascii_lowercase())
            .collect::<Vec<_>>();
        values.sort();
        values.dedup();
        format!(
            "{}:{}:{}:{}:{}",
            self.hive.as_str(),
            self.normalized_path().to_ascii_lowercase(),
            self.wow64.as_str(),
            if self.enumerate_subkeys {
                "enum"
            } else {
                "read"
            },
            values.join(",")
        )
    }

    pub fn display_summary(&self) -> String {
        let mode = if self.enumerate_subkeys {
            "（枚举子键）"
        } else {
            ""
        };
        let path = self.normalized_path();
        if self.values.is_empty() {
            format!("{}\\{}{}", self.hive.as_str(), path, mode)
        } else {
            format!(
                "{}\\{} [{}]{}",
                self.hive.as_str(),
                path,
                self.values.join(", "),
                mode
            )
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderSpec {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub default_enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub well_known_roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry_hints: Vec<RegistryHint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry_enum_hints: Vec<RegistryHint>,
}

impl ProviderSpec {
    pub fn all_registry_hints(&self) -> Vec<RegistryHint> {
        let mut out =
            Vec::with_capacity(self.registry_hints.len() + self.registry_enum_hints.len());
        for hint in &self.registry_hints {
            let mut normalized = hint.clone();
            normalized.enumerate_subkeys = false;
            out.push(normalized);
        }
        for hint in &self.registry_enum_hints {
            let mut normalized = hint.clone();
            normalized.enumerate_subkeys = true;
            out.push(normalized);
        }
        out
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RegistrySubkey {
    pub name: String,
    pub values: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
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
    pub declared_registry_hints: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_well_known_roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_slots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ProviderSpec>,
    pub approved_permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_registry_hints: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_well_known_roots: Vec<String>,
    pub approved_roots: BTreeMap<String, Vec<String>>,
    pub rejected_roots: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_unsigned: bool,
}

impl Settings {
    pub fn effective_kind(&self) -> &str {
        if self.kind.is_empty() {
            "plugin"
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry_hints: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub well_known_roots: Vec<String>,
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
    pub registry_hints: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub well_known_roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_slots: Vec<String>,
    pub fingerprint: Option<String>,
    pub file_count: usize,
    pub enabled: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PendingPath {
    pub plugin_id: String,
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider_label: String,
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SourceError {
    pub plugin_id: String,
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider_label: String,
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
