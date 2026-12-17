mod lua;
mod wasm;

use legion_common::{
    Snapshot,
    plugin_ui::{UiActionValue, UiContribution, UiSlot},
};
use legion_plugin_sdk::{ControlAction, Permission, RuntimeKind, Trigger};

use crate::PluginError;

pub(crate) use lua::sandbox;

pub(crate) trait ExtensionRuntime: Send {
    fn on_event(
        &mut self,
        trigger: Trigger,
        state: &Snapshot,
    ) -> Result<Vec<ControlAction>, PluginError>;

    fn render_ui(&mut self, state: &Snapshot) -> Result<Vec<UiContribution>, PluginError>;

    fn on_ui_action(
        &mut self,
        view_id: &str,
        control_id: &str,
        value: &UiActionValue,
        state: &Snapshot,
    ) -> Result<Vec<ControlAction>, PluginError>;
}

pub(crate) fn load(
    kind: RuntimeKind,
    id: &str,
    source: &str,
    permissions: &[Permission],
    allowed_slots: &[UiSlot],
) -> Result<Box<dyn ExtensionRuntime>, PluginError> {
    match kind {
        RuntimeKind::Lua => Ok(Box::new(lua::LuaExtensionRuntime::load(
            id,
            source,
            permissions,
            allowed_slots,
        )?)),
        RuntimeKind::Wasm => wasm::load(id, source, permissions, allowed_slots),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legion_common::{
        PerformanceMode,
        plugin_ui::{UiBadgeTone, UiControl},
    };

    #[test]
    fn lua_cannot_access_os_or_swallow_instruction_limit() {
        let mut runtime = load(
            RuntimeKind::Lua,
            "sandbox",
            "return function() assert(os == nil and pcall == nil); while true do end end",
            &[],
            &[],
        )
        .unwrap();
        let state = test_snapshot();
        let error = runtime.on_event(Trigger::Startup, &state).unwrap_err();
        assert!(error.to_string().contains("instruction budget"));
    }

    #[test]
    fn lua_module_renders_declarative_ui_and_handles_actions() {
        let script = r#"
            local threshold = 80
            return {
                render_ui = function(state)
                    return {
                        id = "main",
                        slot = "sidebar",
                        title = "快捷控制",
                        summary = "按需控制设备状态",
                        icon = "sliders",
                        controls = {
                            { kind = "badge", id = "status", label = "活跃", tone = "positive" },
                            { kind = "toggle", id = "eco", label = "电池养护", value = state.battery_conservation == true },
                            { kind = "select", id = "mode", label = "性能模式", value = state.performance_mode or "balanced", options = {
                                { value = "quiet", label = "安静" },
                                { value = "balanced", label = "均衡" },
                                { value = "performance", label = "野兽" },
                            }},
                            { kind = "slider", id = "limit", label = "温度阈值", min = 60, max = 95, step = 5, value = threshold, unit = "°C" },
                            { kind = "button", id = "quiet-now", label = "立即安静" },
                            { kind = "text", id = "note", label = "当前阈值", text = tostring(threshold) .. "°C" },
                        }
                    }
                end,
                on_ui_action = function(control_id, value, _state)
                    if control_id == "eco" then
                        legion.set_conservation(value)
                    elseif control_id == "mode" then
                        legion.set_performance(value)
                    elseif control_id == "limit" then
                        threshold = value
                    elseif control_id == "quiet-now" then
                        legion.set_performance("quiet")
                    end
                end,
            }
        "#;
        let mut runtime = load(
            RuntimeKind::Lua,
            "quick-controls",
            script,
            &[
                Permission::ReadState,
                Permission::SetPerformance,
                Permission::SetConservation,
            ],
            &[UiSlot::Sidebar],
        )
        .unwrap();
        let state = test_snapshot();
        let views = runtime.render_ui(&state).unwrap();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].slot, UiSlot::Sidebar);
        assert_eq!(views[0].controls.len(), 6);
        assert!(matches!(
            &views[0].controls[0],
            UiControl::Badge {
                tone: UiBadgeTone::Positive,
                ..
            }
        ));

        let actions = runtime
            .on_ui_action(
                "main",
                "mode",
                &UiActionValue::String("quiet".into()),
                &state,
            )
            .unwrap();
        assert_eq!(
            actions,
            vec![ControlAction::Performance {
                mode: PerformanceMode::Quiet
            }]
        );

        let actions = runtime
            .on_ui_action("main", "limit", &UiActionValue::Int(85), &state)
            .unwrap();
        assert!(actions.is_empty());
        let updated = runtime.render_ui(&state).unwrap();
        assert!(matches!(
            &updated[0].controls[3],
            UiControl::Slider { value: 85, .. }
        ));
    }

    #[test]
    fn render_ui_rejects_undeclared_slots_and_hardware_side_effects() {
        let mut undeclared = load(
            RuntimeKind::Lua,
            "undeclared",
            r#"return { render_ui = function() return { id = "main", slot = "keyboard", title = "Test", controls = {} } end }"#,
            &[],
            &[UiSlot::Sidebar],
        )
        .unwrap();
        assert!(undeclared.render_ui(&test_snapshot()).is_err());

        let mut side_effect = load(
            RuntimeKind::Lua,
            "side-effect",
            r#"return { render_ui = function() legion.set_performance("quiet"); return nil end }"#,
            &[Permission::SetPerformance],
            &[UiSlot::Sidebar],
        )
        .unwrap();
        assert!(side_effect.render_ui(&test_snapshot()).is_err());
    }

    #[test]
    fn wasm_runtime_reports_unsupported() {
        let error = match load(RuntimeKind::Wasm, "demo", "", &[], &[UiSlot::Sidebar]) {
            Ok(_) => panic!("expected wasm runtime to be unsupported"),
            Err(error) => error,
        };
        assert!(matches!(error, PluginError::UnsupportedRuntime("wasm")));
    }

    fn test_snapshot() -> Snapshot {
        Snapshot {
            mock: true,
            agent_version: None,
            performance_mode: Some(PerformanceMode::Balanced),
            performance_modes: Vec::new(),
            battery_conservation: Some(false),
            machine: None,
            conflicts: None,
            telemetry: Default::default(),
            advanced: Default::default(),
            active_plugins: Vec::new(),
            extensions: None,
        }
    }
}
