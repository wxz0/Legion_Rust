use serde::{Deserialize, Serialize};

use crate::{ControlAction, Trigger};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationRule {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    pub trigger: Trigger,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_celsius_at_least: Option<i32>,
    #[serde(default = "default_cooldown")]
    pub cooldown_seconds: u64,
    pub actions: Vec<ControlAction>,
}

const fn default_enabled() -> bool {
    true
}

const fn default_cooldown() -> u64 {
    10
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationConfig {
    #[serde(default, rename = "pipeline")]
    pub rules: Vec<AutomationRule>,
}
