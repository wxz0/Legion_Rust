//! Capabilities and services available to script plugins.

use serde::{Deserialize, Serialize};

pub use legion_common::{ControlAction, Trigger};

pub const HOST_VERSION: u16 = 2;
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
pub enum TrustTier {
    #[default]
    Development,
    Official,
    Community,
}
