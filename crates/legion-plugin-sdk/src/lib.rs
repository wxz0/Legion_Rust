//! Capabilities and services available to script plugins.

use serde::{Deserialize, Serialize};

pub use legion_common::plugin_ui::{
    UiActionValue, UiBadgeTone, UiContribution, UiControl, UiDirectoryEntry, UiOption, UiSlot,
};
pub use legion_common::{ControlAction, Trigger};

pub const HOST_VERSION: u16 = 3;
pub const ACTION_LIMIT: usize = 4;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    ReadState,
    SetPerformance,
    SetConservation,
    GameDiscoveryRead,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeKind {
    #[default]
    Lua,
    Wasm,
}

impl RuntimeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lua => "lua",
            Self::Wasm => "wasm",
        }
    }

    pub const fn default_entry(self) -> &'static str {
        match self {
            Self::Lua => "plugin.lua",
            Self::Wasm => "plugin.wasm",
        }
    }
}

pub fn default_slots_for_kind(kind: &str) -> Vec<UiSlot> {
    match kind {
        "game_discovery" => vec![UiSlot::GameSchedulerDiscovery],
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustTier {
    #[default]
    Development,
    Official,
    Community,
}
