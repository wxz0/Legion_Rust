use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

use legion_common::{
    PerformanceMode, Snapshot,
    plugin_ui::{
        MAX_VIEWS_PER_PLUGIN, UiActionValue, UiBadgeTone, UiContribution, UiControl,
        UiDirectoryEntry, UiOption, UiSlot, validate_contribution,
    },
};
use legion_plugin_sdk::{ACTION_LIMIT, ControlAction, Permission, Trigger};
use mlua::{
    ChunkMode, Function, HookTriggers, Lua, LuaOptions, RegistryKey, StdLib, Table, Value, VmState,
};

use crate::{
    PluginError,
    discovery::Files,
    parse::install_lua_parse,
    storage::{PluginStorage, install_lua_storage},
};

use super::ExtensionRuntime;

const MEMORY_LIMIT: usize = 2 * 1024 * 1024;
pub(crate) const CALLBACK_TICKS: u32 = 100;

pub(crate) struct LuaExtensionRuntime {
    id: String,
    lua: Lua,
    on_event: Option<RegistryKey>,
    render_ui: Option<RegistryKey>,
    on_ui_action: Option<RegistryKey>,
    queue: Arc<Mutex<Vec<ControlAction>>>,
    allow_actions: Arc<AtomicBool>,
    storage: Arc<Mutex<PluginStorage>>,
    allow_storage_write: Arc<AtomicBool>,
    ticks: Arc<AtomicU32>,
    read_state: bool,
    allowed_slots: BTreeSet<UiSlot>,
}

impl LuaExtensionRuntime {
    pub fn load(
        id: &str,
        source: &str,
        permissions: &[Permission],
        allowed_slots: &[UiSlot],
        initial_storage: PluginStorage,
        files: Option<Files>,
    ) -> Result<Self, PluginError> {
        let (lua, ticks) = sandbox(
            StdLib::MATH | StdLib::TABLE | StdLib::STRING,
            MEMORY_LIMIT,
            CALLBACK_TICKS,
        )?;
        let globals = lua.globals();
        let queue = Arc::new(Mutex::new(Vec::new()));
        let allow_actions = Arc::new(AtomicBool::new(false));
        let storage = Arc::new(Mutex::new(initial_storage));
        let allow_storage_write = Arc::new(AtomicBool::new(false));
        let host = lua.create_table()?;
        if permissions.contains(&Permission::SetPerformance) {
            let queue = queue.clone();
            let allow_actions = allow_actions.clone();
            host.set(
                "set_performance",
                lua.create_function(move |_, mode: String| {
                    let mode = mode.parse().map_err(mlua::Error::runtime)?;
                    push(&queue, &allow_actions, ControlAction::Performance { mode })
                })?,
            )?;
        }
        if permissions.contains(&Permission::SetConservation) {
            let queue = queue.clone();
            let allow_actions = allow_actions.clone();
            host.set(
                "set_conservation",
                lua.create_function(move |_, enabled: bool| {
                    push(
                        &queue,
                        &allow_actions,
                        ControlAction::Conservation { enabled },
                    )
                })?,
            )?;
        }
        host.set(
            "storage",
            install_lua_storage(&lua, Arc::clone(&storage), Arc::clone(&allow_storage_write))?,
        )?;
        host.set("parse", install_lua_parse(&lua)?)?;
        if let Some(files) = files {
            let files = Arc::new(files);
            host.set(
                "include",
                lua.create_function(move |lua, name: String| {
                    if !name.starts_with("lib/") || !name.ends_with(".lua") {
                        return Err(mlua::Error::runtime("invalid plugin module path"));
                    }
                    let bytes = files
                        .get(&name)
                        .ok_or_else(|| mlua::Error::runtime("plugin module missing"))?;
                    lua.load(bytes)
                        .set_mode(ChunkMode::Text)
                        .set_name(name)
                        .eval::<Value>()
                })?,
            )?;
        }
        globals.raw_set("legion", host)?;
        let exported: Value = lua
            .load(source)
            .set_name(id)
            .set_mode(ChunkMode::Text)
            .eval()?;
        let (on_event, render_ui, on_ui_action) = match exported {
            Value::Function(callback) => (Some(lua.create_registry_value(callback)?), None, None),
            Value::Table(module) => {
                let on_event = optional_function(&lua, &module, "on_event")?;
                let render_ui = optional_function(&lua, &module, "render_ui")?;
                let on_ui_action = optional_function(&lua, &module, "on_ui_action")?;
                if on_event.is_none() && render_ui.is_none() && on_ui_action.is_none() {
                    return Err(PluginError::Lua(mlua::Error::runtime(
                        "plugin module must export at least one of on_event, render_ui, or on_ui_action",
                    )));
                }
                (on_event, render_ui, on_ui_action)
            }
            _ => {
                return Err(PluginError::Lua(mlua::Error::runtime(
                    "plugin script must return a function or module table",
                )));
            }
        };
        queue.lock().unwrap().clear();
        Ok(Self {
            id: id.into(),
            lua,
            on_event,
            render_ui,
            on_ui_action,
            queue,
            allow_actions,
            storage,
            allow_storage_write,
            ticks,
            read_state: permissions.contains(&Permission::ReadState),
            allowed_slots: allowed_slots.iter().copied().collect(),
        })
    }

    pub fn exports_ui(
        id: &str,
        source: &str,
        permissions: &[Permission],
        allowed_slots: &[UiSlot],
        files: Option<&Files>,
    ) -> Result<bool, PluginError> {
        let (lua, _) = sandbox(
            StdLib::MATH | StdLib::TABLE | StdLib::STRING,
            MEMORY_LIMIT,
            CALLBACK_TICKS,
        )?;
        let host = lua.create_table()?;
        let storage = Arc::new(Mutex::new(PluginStorage::default()));
        let allow_storage_write = Arc::new(AtomicBool::new(false));
        host.set(
            "storage",
            install_lua_storage(&lua, storage, allow_storage_write)?,
        )?;
        host.set("parse", install_lua_parse(&lua)?)?;
        if let Some(files) = files.cloned() {
            let files = Arc::new(files);
            host.set(
                "include",
                lua.create_function(move |lua, name: String| {
                    if !name.starts_with("lib/") || !name.ends_with(".lua") {
                        return Err(mlua::Error::runtime("invalid plugin module path"));
                    }
                    let bytes = files
                        .get(&name)
                        .ok_or_else(|| mlua::Error::runtime("plugin module missing"))?;
                    lua.load(bytes)
                        .set_mode(ChunkMode::Text)
                        .set_name(name)
                        .eval::<Value>()
                })?,
            )?;
        }
        let _ = (permissions, allowed_slots);
        lua.globals().raw_set("legion", host)?;
        let exported: Value = lua
            .load(source)
            .set_name(id)
            .set_mode(ChunkMode::Text)
            .eval()?;
        match exported {
            Value::Table(module) => {
                let render_ui = optional_function(&lua, &module, "render_ui")?;
                let on_ui_action = optional_function(&lua, &module, "on_ui_action")?;
                Ok(render_ui.is_some() || on_ui_action.is_some())
            }
            _ => Ok(false),
        }
    }

    fn build_snapshot(&self, state: &Snapshot) -> mlua::Result<Table> {
        let snapshot = self.lua.create_table()?;
        if self.read_state {
            let mode = match state.performance_mode {
                Some(PerformanceMode::Quiet) => Some("quiet"),
                Some(PerformanceMode::Balanced) => Some("balanced"),
                Some(PerformanceMode::Performance) => Some("performance"),
                None => None,
            };
            snapshot.set("performance_mode", mode)?;
            snapshot.set("battery_conservation", state.battery_conservation)?;
            snapshot.set("gpu_temperature", state.telemetry.gpu_celsius)?;
            snapshot.set("battery_percent", state.telemetry.battery_percent)?;
        }
        Ok(snapshot)
    }

    fn parse_contributions(&self, value: Value) -> Result<Vec<UiContribution>, PluginError> {
        let raw_views = match value {
            Value::Nil => return Ok(Vec::new()),
            Value::Table(table) => {
                if table.contains_key("slot")? || table.contains_key("controls")? {
                    vec![table]
                } else {
                    let mut list = Vec::new();
                    for item in table.sequence_values::<Table>() {
                        list.push(item?);
                        if list.len() > MAX_VIEWS_PER_PLUGIN {
                            return Err(PluginError::Lua(mlua::Error::runtime(
                                "plugin UI contributions exceed limit",
                            )));
                        }
                    }
                    list
                }
            }
            _ => {
                return Err(PluginError::Lua(mlua::Error::runtime(
                    "render_ui must return nil, a view table, or an array of view tables",
                )));
            }
        };
        let mut seen_view_ids = BTreeSet::new();
        let mut views = Vec::with_capacity(raw_views.len());
        for table in raw_views {
            let id: String = table.get("id")?;
            let slot_name: String = table.get("slot")?;
            let Some(slot) = UiSlot::parse(&slot_name) else {
                return Err(PluginError::Lua(mlua::Error::runtime(format!(
                    "unknown UI slot: {slot_name}"
                ))));
            };
            if !self.allowed_slots.contains(&slot) {
                return Err(PluginError::Lua(mlua::Error::runtime(format!(
                    "UI slot '{slot_name}' is not declared in manifest ui_slots"
                ))));
            }
            if !seen_view_ids.insert(id.clone()) {
                return Err(PluginError::Lua(mlua::Error::runtime(format!(
                    "duplicate UI view id: {id}"
                ))));
            }
            let title: String = table.get("title")?;
            let summary: Option<String> = table.get("summary")?;
            let icon: Option<String> = table.get("icon")?;
            let controls_table: Option<Table> = table.get("controls")?;
            let mut controls = Vec::new();
            if let Some(controls_table) = controls_table {
                for entry in controls_table.sequence_values::<Table>() {
                    controls.push(parse_control(&entry?)?);
                }
            }
            let contribution = UiContribution {
                plugin_id: self.id.clone(),
                id,
                slot,
                title,
                summary,
                icon,
                controls,
            };
            validate_contribution(&contribution)
                .map_err(|reason| PluginError::Lua(mlua::Error::runtime(reason)))?;
            views.push(contribution);
        }
        Ok(views)
    }
}

impl ExtensionRuntime for LuaExtensionRuntime {
    fn on_event(
        &mut self,
        trigger: Trigger,
        state: &Snapshot,
    ) -> Result<Vec<ControlAction>, PluginError> {
        let Some(key) = &self.on_event else {
            return Ok(Vec::new());
        };
        self.ticks.store(CALLBACK_TICKS, Ordering::Relaxed);
        self.queue.lock().unwrap().clear();
        self.allow_actions.store(true, Ordering::Relaxed);
        self.allow_storage_write.store(true, Ordering::Relaxed);
        let snapshot = self.build_snapshot(state)?;
        let callback: Function = self.lua.registry_value(key)?;
        let result = callback.call::<()>((trigger.as_str(), snapshot));
        self.allow_actions.store(false, Ordering::Relaxed);
        self.allow_storage_write.store(false, Ordering::Relaxed);
        let actions = std::mem::take(&mut *self.queue.lock().unwrap());
        result.map(|()| actions).map_err(PluginError::from)
    }

    fn render_ui(&mut self, state: &Snapshot) -> Result<Vec<UiContribution>, PluginError> {
        let Some(key) = &self.render_ui else {
            return Ok(Vec::new());
        };
        if self.allowed_slots.is_empty() {
            return Ok(Vec::new());
        }
        self.ticks.store(CALLBACK_TICKS, Ordering::Relaxed);
        self.queue.lock().unwrap().clear();
        self.allow_actions.store(false, Ordering::Relaxed);
        self.allow_storage_write.store(false, Ordering::Relaxed);
        let snapshot = self.build_snapshot(state)?;
        let callback: Function = self.lua.registry_value(key)?;
        let value: Value = callback.call(snapshot)?;
        self.parse_contributions(value)
    }

    fn on_ui_action(
        &mut self,
        view_id: &str,
        control_id: &str,
        value: &UiActionValue,
        state: &Snapshot,
    ) -> Result<Vec<ControlAction>, PluginError> {
        let Some(key) = &self.on_ui_action else {
            return Ok(Vec::new());
        };
        self.ticks.store(CALLBACK_TICKS, Ordering::Relaxed);
        self.queue.lock().unwrap().clear();
        self.allow_actions.store(true, Ordering::Relaxed);
        self.allow_storage_write.store(true, Ordering::Relaxed);
        let snapshot = self.build_snapshot(state)?;
        let lua_value = match value {
            UiActionValue::Trigger => Value::Nil,
            UiActionValue::Bool(flag) => Value::Boolean(*flag),
            UiActionValue::String(text) => Value::String(self.lua.create_string(text)?),
            UiActionValue::Int(number) => Value::Integer(i64::from(*number)),
            UiActionValue::DirectoryAdd(path) => {
                let table = self.lua.create_table()?;
                table.set("op", "add")?;
                table.set("path", path.as_str())?;
                Value::Table(table)
            }
            UiActionValue::DirectoryRemove(path) => {
                let table = self.lua.create_table()?;
                table.set("op", "remove")?;
                table.set("path", path.as_str())?;
                Value::Table(table)
            }
            UiActionValue::DirectoryToggle { path, enabled } => {
                let table = self.lua.create_table()?;
                table.set("op", "toggle")?;
                table.set("path", path.as_str())?;
                table.set("enabled", *enabled)?;
                Value::Table(table)
            }
        };
        let callback: Function = self.lua.registry_value(key)?;
        let result = callback.call::<()>((control_id, lua_value, snapshot, view_id));
        self.allow_actions.store(false, Ordering::Relaxed);
        self.allow_storage_write.store(false, Ordering::Relaxed);
        let actions = std::mem::take(&mut *self.queue.lock().unwrap());
        result.map(|()| actions).map_err(PluginError::from)
    }

    fn take_dirty_storage(&mut self) -> Option<PluginStorage> {
        let mut guard = self.storage.lock().unwrap();
        if !guard.is_dirty() {
            return None;
        }
        guard.clear_dirty();
        Some(guard.clone())
    }
}

fn optional_function(
    lua: &Lua,
    table: &Table,
    key: &str,
) -> Result<Option<RegistryKey>, mlua::Error> {
    match table.get::<Value>(key)? {
        Value::Nil => Ok(None),
        Value::Function(func) => Ok(Some(lua.create_registry_value(func)?)),
        _ => Err(mlua::Error::runtime(format!(
            "plugin module field '{key}' must be a function"
        ))),
    }
}

fn parse_control(table: &Table) -> mlua::Result<UiControl> {
    let kind: String = table.get("kind")?;
    let id: String = table.get("id")?;
    match kind.as_str() {
        "toggle" => Ok(UiControl::Toggle {
            id,
            label: table.get("label")?,
            description: table.get("description")?,
            value: table.get("value")?,
            enabled: table.get::<Option<bool>>("enabled")?.unwrap_or(true),
        }),
        "select" => {
            let raw_options: Table = table.get("options")?;
            let mut options = Vec::new();
            for item in raw_options.sequence_values::<Value>() {
                match item? {
                    Value::String(text) => {
                        let s = text.to_str()?.to_string();
                        options.push(UiOption {
                            value: s.clone(),
                            label: s,
                        });
                    }
                    Value::Table(opt) => {
                        options.push(UiOption {
                            value: opt.get("value")?,
                            label: opt.get("label")?,
                        });
                    }
                    _ => {
                        return Err(mlua::Error::runtime(
                            "select option must be a string or { value, label } table",
                        ));
                    }
                }
            }
            Ok(UiControl::Select {
                id,
                label: table.get("label")?,
                description: table.get("description")?,
                options,
                value: table.get("value")?,
                enabled: table.get::<Option<bool>>("enabled")?.unwrap_or(true),
            })
        }
        "slider" => Ok(UiControl::Slider {
            id,
            label: table.get("label")?,
            description: table.get("description")?,
            min: table.get("min")?,
            max: table.get("max")?,
            step: table.get::<Option<i32>>("step")?.unwrap_or(1),
            value: table.get("value")?,
            unit: table.get("unit")?,
            enabled: table.get::<Option<bool>>("enabled")?.unwrap_or(true),
        }),
        "button" => {
            let confirm_text: Option<String> = table
                .get::<Option<String>>("confirm_text")?
                .or(table.get::<Option<String>>("confirm")?);
            Ok(UiControl::Button {
                id,
                label: table.get("label")?,
                description: table.get("description")?,
                danger: table.get::<Option<bool>>("danger")?.unwrap_or(false),
                confirm_text,
                enabled: table.get::<Option<bool>>("enabled")?.unwrap_or(true),
            })
        }
        "input" => Ok(UiControl::Input {
            id,
            label: table.get("label")?,
            description: table.get("description")?,
            placeholder: table.get("placeholder")?,
            value: table.get::<Option<String>>("value")?.unwrap_or_default(),
            max_len: table.get::<Option<u16>>("max_len")?.unwrap_or(128),
            enabled: table.get::<Option<bool>>("enabled")?.unwrap_or(true),
        }),
        "progress" => {
            let tone = match table.get::<Option<String>>("tone")? {
                Some(name) => UiBadgeTone::parse(&name).ok_or_else(|| {
                    mlua::Error::runtime(format!("unknown progress tone: {name}"))
                })?,
                None => UiBadgeTone::Accent,
            };
            Ok(UiControl::Progress {
                id,
                label: table.get("label")?,
                detail: table.get("detail")?,
                value: table.get("value")?,
                tone,
            })
        }
        "directory_list" => {
            let mut items = Vec::new();
            if let Some(raw_items) = table.get::<Option<Table>>("items")? {
                for entry in raw_items.sequence_values::<Value>() {
                    match entry? {
                        Value::String(path) => items.push(UiDirectoryEntry {
                            path: path.to_str()?.to_string(),
                            enabled: true,
                        }),
                        Value::Table(dir) => items.push(UiDirectoryEntry {
                            path: dir.get("path")?,
                            enabled: dir.get::<Option<bool>>("enabled")?.unwrap_or(true),
                        }),
                        _ => {
                            return Err(mlua::Error::runtime(
                                "directory_list item must be a path string or { path, enabled } table",
                            ));
                        }
                    }
                }
            }
            Ok(UiControl::DirectoryList {
                id,
                label: table.get("label")?,
                description: table.get("description")?,
                items,
                enabled: table.get::<Option<bool>>("enabled")?.unwrap_or(true),
            })
        }
        "text" => Ok(UiControl::Text {
            id,
            label: table.get("label")?,
            text: table.get("text")?,
        }),
        "badge" => {
            let tone = match table.get::<Option<String>>("tone")? {
                Some(name) => UiBadgeTone::parse(&name)
                    .ok_or_else(|| mlua::Error::runtime(format!("unknown badge tone: {name}")))?,
                None => UiBadgeTone::Neutral,
            };
            Ok(UiControl::Badge {
                id,
                label: table.get("label")?,
                tone,
            })
        }
        other => Err(mlua::Error::runtime(format!(
            "unsupported UI control kind: {other}"
        ))),
    }
}

pub(crate) fn sandbox(
    libraries: StdLib,
    memory_limit: usize,
    instruction_ticks: u32,
) -> mlua::Result<(Lua, Arc<AtomicU32>)> {
    let lua = Lua::new_with(libraries, LuaOptions::default())?;
    lua.set_memory_limit(memory_limit)?;
    let ticks = Arc::new(AtomicU32::new(instruction_ticks));
    let budget = ticks.clone();
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(1000),
        move |_, _| {
            let remaining = budget
                .load(Ordering::Relaxed)
                .checked_sub(1)
                .ok_or_else(|| mlua::Error::runtime("Lua instruction budget exceeded"))?;
            budget.store(remaining, Ordering::Relaxed);
            Ok(VmState::Continue)
        },
    )?;
    let globals = lua.globals();
    for key in [
        "load",
        "loadfile",
        "dofile",
        "require",
        "io",
        "os",
        "package",
        "debug",
        "pcall",
        "xpcall",
        "getmetatable",
        "setmetatable",
        "collectgarbage",
        "print",
        "warn",
    ] {
        globals.raw_set(key, mlua::Value::Nil)?;
    }
    if libraries.contains(StdLib::STRING) {
        globals
            .get::<mlua::Table>("string")?
            .raw_set("dump", mlua::Value::Nil)?;
    }
    Ok((lua, ticks))
}

fn push(
    queue: &Mutex<Vec<ControlAction>>,
    allow_actions: &AtomicBool,
    action: ControlAction,
) -> mlua::Result<()> {
    if !allow_actions.load(Ordering::Relaxed) {
        return Err(mlua::Error::runtime(
            "hardware actions are not permitted during render_ui",
        ));
    }
    let mut queue = queue.lock().unwrap();
    if queue.len() >= ACTION_LIMIT {
        return Err(mlua::Error::runtime("Lua action limit exceeded"));
    }
    queue.push(action);
    Ok(())
}
