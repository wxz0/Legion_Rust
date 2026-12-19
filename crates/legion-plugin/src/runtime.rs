mod lua;
mod wasm;

use legion_common::{
    Snapshot,
    plugin_ui::{UiActionValue, UiContribution, UiSlot},
};
use legion_plugin_sdk::{ControlAction, Permission, RuntimeKind, Trigger};

use crate::{PluginError, discovery::Files, storage::PluginStorage};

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

    fn take_dirty_storage(&mut self) -> Option<PluginStorage>;
}

pub(crate) fn load(
    kind: RuntimeKind,
    id: &str,
    source: &str,
    permissions: &[Permission],
    allowed_slots: &[UiSlot],
    storage: PluginStorage,
    files: Option<Files>,
) -> Result<Box<dyn ExtensionRuntime>, PluginError> {
    match kind {
        RuntimeKind::Lua => Ok(Box::new(lua::LuaExtensionRuntime::load(
            id,
            source,
            permissions,
            allowed_slots,
            storage,
            files,
        )?)),
        RuntimeKind::Wasm => wasm::load(id, source, permissions, allowed_slots),
    }
}

pub(crate) fn script_exports_ui(
    kind: RuntimeKind,
    id: &str,
    source: &str,
    permissions: &[Permission],
    allowed_slots: &[UiSlot],
    files: Option<&Files>,
) -> Result<bool, PluginError> {
    match kind {
        RuntimeKind::Lua => {
            lua::LuaExtensionRuntime::exports_ui(id, source, permissions, allowed_slots, files)
        }
        RuntimeKind::Wasm => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legion_common::{
        PerformanceMode,
        plugin_ui::{UiBadgeTone, UiControl, UiDirectoryEntry},
    };

    #[test]
    fn lua_cannot_access_os_or_swallow_instruction_limit() {
        let mut runtime = load(
            RuntimeKind::Lua,
            "sandbox",
            "return function() assert(os == nil and pcall == nil); while true do end end",
            &[],
            &[],
            PluginStorage::default(),
            None,
        )
        .unwrap();
        let state = test_snapshot();
        let error = runtime.on_event(Trigger::Startup, &state).unwrap_err();
        assert!(error.to_string().contains("instruction budget"));
    }

    #[test]
    fn lua_module_renders_all_declarative_controls_and_persists_storage() {
        let script = r#"
            return {
                render_ui = function(state)
                    local filter = legion.storage.get("filter") or ""
                    local dirs = legion.storage.get("dirs") or {}
                    local threshold = legion.storage.get("threshold") or 80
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
                            { kind = "button", id = "quiet-now", label = "立即安静", confirm = "确认立即切换？" },
                            { kind = "input", id = "filter", label = "过滤词", placeholder = "输入关键词", value = filter, max_len = 64 },
                            { kind = "progress", id = "prog", label = "索引进度", detail = "60%", value = 60, tone = "accent" },
                            { kind = "directory_list", id = "dirs", label = "目录列表", items = dirs },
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
                        legion.storage.set("threshold", value)
                    elseif control_id == "filter" then
                        legion.storage.set("filter", value)
                    elseif control_id == "dirs" then
                        local dirs = legion.storage.get("dirs") or {}
                        if value.op == "add" then
                            table.insert(dirs, { path = value.path, enabled = true })
                        elseif value.op == "toggle" then
                            for _, item in ipairs(dirs) do
                                if item.path == value.path then
                                    item.enabled = value.enabled
                                end
                            end
                        elseif value.op == "remove" then
                            local kept = {}
                            for _, item in ipairs(dirs) do
                                if item.path ~= value.path then
                                    table.insert(kept, item)
                                end
                            end
                            dirs = kept
                        end
                        legion.storage.set("dirs", dirs)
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
            PluginStorage::default(),
            None,
        )
        .unwrap();
        let state = test_snapshot();
        let views = runtime.render_ui(&state).unwrap();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].slot, UiSlot::Sidebar);
        assert_eq!(views[0].controls.len(), 9);
        assert!(matches!(
            &views[0].controls[4],
            UiControl::Button {
                confirm_text: Some(text),
                ..
            } if text == "确认立即切换？"
        ));
        assert!(matches!(
            &views[0].controls[6],
            UiControl::Progress {
                value: 60,
                tone: UiBadgeTone::Accent,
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

        runtime
            .on_ui_action("main", "limit", &UiActionValue::Int(85), &state)
            .unwrap();
        runtime
            .on_ui_action(
                "main",
                "filter",
                &UiActionValue::String("elden".into()),
                &state,
            )
            .unwrap();
        runtime
            .on_ui_action(
                "main",
                "dirs",
                &UiActionValue::DirectoryAdd(r"D:\Games".into()),
                &state,
            )
            .unwrap();
        runtime
            .on_ui_action(
                "main",
                "dirs",
                &UiActionValue::DirectoryToggle {
                    path: r"D:\Games".into(),
                    enabled: false,
                },
                &state,
            )
            .unwrap();

        let dirty = runtime
            .take_dirty_storage()
            .expect("storage should be dirty");
        assert_eq!(dirty.get("threshold"), Some(&serde_json::json!(85)));
        assert_eq!(dirty.get("filter"), Some(&serde_json::json!("elden")));
        assert!(runtime.take_dirty_storage().is_none());

        let updated = runtime.render_ui(&state).unwrap();
        assert!(matches!(
            &updated[0].controls[3],
            UiControl::Slider { value: 85, .. }
        ));
        assert!(matches!(
            &updated[0].controls[5],
            UiControl::Input { value, .. } if value == "elden"
        ));
        assert!(matches!(
            &updated[0].controls[7],
            UiControl::DirectoryList { items, .. }
                if items == &[UiDirectoryEntry { path: r"D:\Games".into(), enabled: false }]
        ));
    }

    #[test]
    fn render_ui_rejects_undeclared_slots_hardware_and_storage_writes() {
        let mut undeclared = load(
            RuntimeKind::Lua,
            "undeclared",
            r#"return { render_ui = function() return { id = "main", slot = "keyboard", title = "Test", controls = {} } end }"#,
            &[],
            &[UiSlot::Sidebar],
            PluginStorage::default(),
            None,
        )
        .unwrap();
        assert!(undeclared.render_ui(&test_snapshot()).is_err());

        let mut side_effect = load(
            RuntimeKind::Lua,
            "side-effect",
            r#"return { render_ui = function() legion.set_performance("quiet"); return nil end }"#,
            &[Permission::SetPerformance],
            &[UiSlot::Sidebar],
            PluginStorage::default(),
            None,
        )
        .unwrap();
        assert!(side_effect.render_ui(&test_snapshot()).is_err());

        let mut storage_write = load(
            RuntimeKind::Lua,
            "storage-write",
            r#"return { render_ui = function() legion.storage.set("k", "v"); return nil end }"#,
            &[],
            &[UiSlot::Sidebar],
            PluginStorage::default(),
            None,
        )
        .unwrap();
        assert!(storage_write.render_ui(&test_snapshot()).is_err());
    }

    #[test]
    fn wasm_runtime_reports_unsupported() {
        let error = match load(
            RuntimeKind::Wasm,
            "demo",
            "",
            &[],
            &[UiSlot::Sidebar],
            PluginStorage::default(),
            None,
        ) {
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
