use std::{
    collections::BTreeSet,
    io::{self, Read},
    path::Path,
};

use legion_common::{BiosVersion, MachineInformation};
use serde::Deserialize;

const BUNDLED: &str = include_str!("../../../profiles/quirks/j2cn.toml");
const PROFILE_LIMIT: u64 = 64 * 1024;
const RULE_LIMIT: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum QuirkError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Toml(#[from] toml::de::Error),
    #[error("invalid, duplicate or excess quirk: {0}")]
    Invalid(String),
}

#[derive(Clone, Copy, Debug, Deserialize, Ord, PartialOrd, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Feature {
    CpuOverclock,
    GpuOverclock,
    PerformanceMode,
    BatteryConservation,
    AlwaysOnUsb,
    BatteryNightCharge,
    FlipToStart,
    InstantBoot,
    CustomPower,
    CustomFanCurve,
    GraphicsMode,
    DisplayRefresh,
    Hdr,
    Overdrive,
    RestartDiscreteGpu,
    ScreenBrightness,
    KeyboardRgb,
    KeyboardWhite,
    LogoLight,
    FnLock,
    WinKeyLock,
    TouchpadLock,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quirks {
    #[serde(default, rename = "quirk")]
    rules: Vec<Rule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    model_prefix: Option<String>,
    bios_prefix: String,
    bios_version_lt: Option<u32>,
    #[serde(default)]
    disable_features: Vec<Feature>,
    #[serde(default)]
    reapply_custom_mode_on_resume: bool,
    #[serde(default)]
    quiet_to_performance_via_balanced: bool,
    reason: String,
    source: Option<String>,
}

#[derive(Default)]
pub(crate) struct Policy {
    pub disabled: BTreeSet<Feature>,
    pub reapply_custom_mode_on_resume: bool,
    pub quiet_to_performance_via_balanced: bool,
    pub applied: Vec<String>,
}

impl Quirks {
    pub fn load(additional: Option<&Path>) -> Result<Self, QuirkError> {
        let mut loaded: Self = toml::from_str(BUNDLED)?;
        if let Some(path) = additional {
            let extra = read_profile(path)?;
            loaded.rules.extend(extra.rules);
        }
        let mut ids = BTreeSet::new();
        for rule in &loaded.rules {
            if !ids.insert(&rule.id)
                || ids.len() > RULE_LIMIT
                || rule.id.is_empty()
                || rule.id.len() > 64
                || !rule
                    .id
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                || !BiosVersion::valid_prefix(&rule.bios_prefix)
                || rule.model_prefix.as_ref().is_some_and(|name| {
                    name.is_empty()
                        || name.len() > 60
                        || !name
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b'-'))
                })
                || rule.reason.trim().is_empty()
                || rule.reason.len() > 240
                || rule
                    .source
                    .as_ref()
                    .is_some_and(|url| !url.starts_with("https://") || url.len() > 400)
                || rule.bios_version_lt == Some(0)
                || (rule.reapply_custom_mode_on_resume
                    && (rule.model_prefix.is_none() || rule.bios_version_lt.is_none()))
            {
                return Err(QuirkError::Invalid(rule.id.clone()));
            }
        }
        Ok(loaded)
    }

    pub fn count(&self) -> usize {
        self.rules.len()
    }

    pub(crate) fn policy(&self, machine: &MachineInformation) -> Policy {
        let mut policy = Policy::default();
        let Some(bios) = &machine.bios_version else {
            return policy;
        };
        for rule in &self.rules {
            if same_firmware(rule, bios) && matches_model(rule, machine) {
                policy.disabled.extend(&rule.disable_features);
                policy.reapply_custom_mode_on_resume |= rule.reapply_custom_mode_on_resume;
                policy.quiet_to_performance_via_balanced |= rule.quiet_to_performance_via_balanced;
                policy.applied.push(rule.id.clone());
            }
        }
        policy
    }
}

fn same_firmware(rule: &Rule, bios: &BiosVersion) -> bool {
    bios.prefix.as_deref() == Some(rule.bios_prefix.as_str())
        && bios
            .version
            .is_some_and(|version| rule.bios_version_lt.is_none_or(|max| version < max))
}

fn matches_model(rule: &Rule, machine: &MachineInformation) -> bool {
    let Some(prefix) = &rule.model_prefix else {
        return true;
    };
    let prefix = prefix.to_ascii_uppercase();
    machine
        .machine_type
        .as_ref()
        .is_some_and(|model| model.starts_with(&prefix))
        || machine.model.as_ref().is_some_and(|model| {
            let model = model.to_ascii_uppercase();
            model.starts_with(&prefix)
                || model
                    .split_ascii_whitespace()
                    .any(|word| word.starts_with(&prefix))
        })
}

fn read_profile(path: &Path) -> Result<Quirks, QuirkError> {
    if !path.symlink_metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "quirks profile must be a regular file",
        )
        .into());
    }
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(PROFILE_LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > PROFILE_LIMIT {
        return Err(
            io::Error::new(io::ErrorKind::InvalidData, "quirks profile exceeds 64 KiB").into(),
        );
    }
    Ok(toml::from_str(&text)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_firmware_family_and_numeric_bios_ceiling() {
        let profile: Quirks = toml::from_str(
            r#"
            [[quirk]]
            id = "sample"
            model_prefix = "16IRX8"
            bios_prefix = "KWCN"
            bios_version_lt = 36
            disable_features = ["custom_fan_curve"]
            reason = "Example"
        "#,
        )
        .unwrap();
        let rule = &profile.rules[0];
        assert!(same_firmware(rule, &BiosVersion::parse("KWCN09WW".into())));
        assert!(!same_firmware(rule, &BiosVersion::parse("KWCN36WW".into())));
        assert!(!same_firmware(rule, &BiosVersion::parse("LPCN09WW".into())));
        assert_eq!(Quirks::load(None).unwrap().count(), 1);
    }
}
