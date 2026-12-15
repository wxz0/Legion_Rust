//! Capabilities and services available to script plugins.

use serde::Deserialize;

pub use legion_common::{ControlAction, Trigger};

pub const HOST_VERSION: u16 = 1;
pub const ACTION_LIMIT: usize = 4;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    ReadState,
    SetPerformance,
    SetConservation,
}
