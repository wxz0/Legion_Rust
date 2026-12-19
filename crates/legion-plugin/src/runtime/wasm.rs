use legion_common::{
    Snapshot,
    plugin_ui::{UiActionValue, UiContribution, UiSlot},
};
use legion_plugin_sdk::{ControlAction, Permission, Trigger};

use crate::PluginError;

pub(crate) fn load(
    _id: &str,
    _source: &str,
    _permissions: &[Permission],
    _allowed_slots: &[UiSlot],
) -> Result<Box<dyn super::ExtensionRuntime>, PluginError> {
    Err(PluginError::UnsupportedRuntime("wasm"))
}

#[allow(dead_code)]
pub(crate) struct WasmExtensionRuntime;

impl super::ExtensionRuntime for WasmExtensionRuntime {
    fn on_event(
        &mut self,
        _trigger: Trigger,
        _state: &Snapshot,
    ) -> Result<Vec<ControlAction>, PluginError> {
        Err(PluginError::UnsupportedRuntime("wasm"))
    }

    fn render_ui(&mut self, _state: &Snapshot) -> Result<Vec<UiContribution>, PluginError> {
        Err(PluginError::UnsupportedRuntime("wasm"))
    }

    fn on_ui_action(
        &mut self,
        _view_id: &str,
        _control_id: &str,
        _value: &UiActionValue,
        _state: &Snapshot,
    ) -> Result<Vec<ControlAction>, PluginError> {
        Err(PluginError::UnsupportedRuntime("wasm"))
    }

    fn take_dirty_storage(&mut self) -> Option<crate::storage::PluginStorage> {
        None
    }
}
