use legion_common::{
    AdvancedAction, AutomationRule, HalError, PerformanceMode, PowerSetting, Snapshot,
};
use serde::{Deserialize, Serialize};

pub const VERSION: u16 = 1;
pub const MAX_FRAME: usize = 64 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub version: u16,
    pub id: u64,
    #[serde(flatten)]
    pub call: Call,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "method", content = "params")]
pub enum Call {
    #[serde(rename = "state.get")]
    GetState,
    #[serde(rename = "state.subscribe")]
    Subscribe,
    #[serde(rename = "state.subscribe_passive")]
    SubscribePassive,
    #[serde(rename = "performance.set_mode")]
    SetPerformance { mode: PerformanceMode },
    #[serde(rename = "battery.set_conservation")]
    SetBatteryConservation { enabled: bool },
    #[serde(rename = "device.apply")]
    Apply(AdvancedAction),
    #[serde(rename = "plugins.reload")]
    ReloadPlugins,
    #[serde(rename = "plugins.set_enabled")]
    SetPluginEnabled { id: String, enabled: bool },
    #[serde(rename = "automation.replace")]
    ReplaceAutomation {
        revision: u32,
        rules: Vec<AutomationRule>,
    },
    #[serde(rename = "performance.apply_preset")]
    ApplyPowerPreset { limits: Vec<PowerSetting> },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Message {
    Response(Response),
    Event(Event),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Response {
    pub version: u16,
    pub id: u64,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Result(Box<Snapshot>),
    Error(ApiError),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Event {
    pub version: u16,
    #[serde(flatten)]
    pub update: Update,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "event", content = "data")]
pub enum Update {
    #[serde(rename = "state.changed")]
    StateChanged(Box<Snapshot>),
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum ApiError {
    #[error("incompatible IPC protocol version")]
    IncompatibleVersion,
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
    #[error("automation rules changed in another client")]
    AutomationChanged,
    #[error("hardware operation failed; see agent logs")]
    Backend,
}

impl From<&HalError> for ApiError {
    fn from(error: &HalError) -> Self {
        match error {
            HalError::Unsupported => Self::Unsupported,
            HalError::AccessDenied => Self::AccessDenied,
            HalError::RequiresAc => Self::RequiresAc,
            HalError::Conflict => Self::Conflict,
            HalError::InvalidValue => Self::InvalidValue,
            HalError::ControlLease => Self::ControlLease,
            HalError::Backend(_) => Self::Backend,
        }
    }
}
