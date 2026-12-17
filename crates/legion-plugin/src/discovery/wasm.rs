//! Reserved WebAssembly discovery runtime boundary.
//!
//! Future Phase 3 will implement this module behind a Cargo feature using `wasmi` or `wasmtime`
//! against the same `Host` trait and verified package boundary.

use legion_common::plugin_discovery::Source;

use crate::PluginError;

use super::{Files, Host};

pub(super) fn run(
    _entry: &str,
    _files: &Files,
    _source: Source,
    _host: &mut dyn Host,
) -> Result<(), PluginError> {
    Err(PluginError::UnsupportedRuntime("wasm"))
}
