use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};

use legion_common::{PerformanceMode, Snapshot};
use legion_plugin_sdk::{ACTION_LIMIT, ControlAction, Permission, Trigger};
use mlua::{ChunkMode, Function, HookTriggers, Lua, LuaOptions, RegistryKey, StdLib, VmState};

const MEMORY_LIMIT: usize = 1024 * 1024;
pub(crate) const CALLBACK_TICKS: u32 = 100;

pub(crate) struct Runtime {
    lua: Lua,
    callback: RegistryKey,
    queue: Arc<Mutex<Vec<ControlAction>>>,
    ticks: Arc<AtomicU32>,
    read_state: bool,
}

impl Runtime {
    pub fn load(id: &str, source: &str, permissions: &[Permission]) -> mlua::Result<Self> {
        let (lua, ticks) = sandbox(StdLib::MATH | StdLib::TABLE, MEMORY_LIMIT, CALLBACK_TICKS)?;
        let globals = lua.globals();
        let queue = Arc::new(Mutex::new(Vec::new()));
        let host = lua.create_table()?;
        if permissions.contains(&Permission::SetPerformance) {
            let queue = queue.clone();
            host.set(
                "set_performance",
                lua.create_function(move |_, mode: String| {
                    let mode = mode.parse().map_err(mlua::Error::runtime)?;
                    push(&queue, ControlAction::Performance { mode })
                })?,
            )?;
        }
        if permissions.contains(&Permission::SetConservation) {
            let queue = queue.clone();
            host.set(
                "set_conservation",
                lua.create_function(move |_, enabled: bool| {
                    push(&queue, ControlAction::Conservation { enabled })
                })?,
            )?;
        }
        globals.raw_set("legion", host)?;
        let callback: Function = lua
            .load(source)
            .set_name(id)
            .set_mode(ChunkMode::Text)
            .eval()?;
        let callback = lua.create_registry_value(callback)?;
        queue.lock().unwrap().clear();
        Ok(Self {
            lua,
            callback,
            queue,
            ticks,
            read_state: permissions.contains(&Permission::ReadState),
        })
    }

    pub fn run(&self, trigger: Trigger, state: &Snapshot) -> mlua::Result<Vec<ControlAction>> {
        self.ticks.store(CALLBACK_TICKS, Ordering::Relaxed);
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
        let callback: Function = self.lua.registry_value(&self.callback)?;
        let result = callback.call::<()>((trigger.as_str(), snapshot));
        let actions = std::mem::take(&mut *self.queue.lock().unwrap());
        result.map(|()| actions)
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

fn push(queue: &Mutex<Vec<ControlAction>>, action: ControlAction) -> mlua::Result<()> {
    let mut queue = queue.lock().unwrap();
    if queue.len() >= ACTION_LIMIT {
        return Err(mlua::Error::runtime("Lua action limit exceeded"));
    }
    queue.push(action);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lua_cannot_access_os_or_swallow_instruction_limit() {
        let runtime = Runtime::load(
            "sandbox",
            "return function() assert(os == nil and pcall == nil); while true do end end",
            &[],
        )
        .unwrap();
        let state = test_snapshot();
        let error = runtime.run(Trigger::Startup, &state).unwrap_err();
        assert!(error.to_string().contains("instruction budget"));
    }

    fn test_snapshot() -> Snapshot {
        Snapshot {
            mock: true,
            agent_version: None,
            performance_mode: Some(PerformanceMode::Balanced),
            performance_modes: Vec::new(),
            battery_conservation: None,
            machine: None,
            conflicts: None,
            telemetry: Default::default(),
            advanced: Default::default(),
            active_plugins: Vec::new(),
            extensions: None,
        }
    }
}
