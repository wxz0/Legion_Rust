use std::cell::RefCell;

use legion_common::plugin_discovery::{RegistryHive, RegistryWow64};
use mlua::{ChunkMode, Function, StdLib, Table, Value};

use crate::{PluginError, parse::install_lua_parse, runtime::sandbox, storage::json_to_lua};

use super::{Files, Host};

pub(super) fn run(
    entry: &str,
    files: &Files,
    provider_id: &str,
    host: &mut dyn Host,
) -> Result<(), PluginError> {
    let (lua, _) = sandbox(
        StdLib::MATH | StdLib::TABLE | StdLib::STRING,
        4 * 1024 * 1024,
        1000,
    )?;
    let host = RefCell::new(host);
    lua.scope(|scope| {
        let api = lua.create_table()?;
        api.set(
            "roots",
            scope.create_function(|_, ()| {
                host.borrow_mut().roots().map_err(mlua::Error::external)
            })?,
        )?;
        api.set(
            "approve_root",
            scope.create_function(|_, path: String| {
                host.borrow_mut()
                    .approve_root(&path)
                    .map_err(mlua::Error::external)
            })?,
        )?;
        api.set(
            "read_text",
            scope.create_function(|_, path: String| {
                host.borrow_mut()
                    .read_text(&path)
                    .map_err(mlua::Error::external)
            })?,
        )?;
        api.set(
            "list_files",
            scope.create_function(|_, dir: String| {
                host.borrow_mut()
                    .list_files(&dir)
                    .map_err(mlua::Error::external)
            })?,
        )?;
        api.set(
            "candidate",
            scope.create_function(
                |_, (path, title, id, options): (String, String, Option<String>, Option<Table>)| {
                    let verified = match options
                        .map(|options| options.raw_get::<Value>("verified"))
                        .transpose()?
                    {
                        None | Some(Value::Nil) => false,
                        Some(Value::Boolean(verified)) => verified,
                        Some(_) => {
                            return Err(mlua::Error::runtime(
                                "candidate option 'verified' must be a boolean",
                            ));
                        }
                    };
                    host.borrow_mut()
                        .candidate(&path, &title, id.as_deref(), verified)
                        .map_err(mlua::Error::external)
                },
            )?,
        )?;
        api.set(
            "exclude",
            scope.create_function(|_, path: String| {
                host.borrow_mut()
                    .exclude(&path)
                    .map_err(mlua::Error::external)
            })?,
        )?;
        api.set(
            "metadata_error",
            scope.create_function(|_, (path, message): (String, String)| {
                host.borrow_mut().metadata_error(&path, &message);
                Ok(())
            })?,
        )?;
        api.set(
            "include",
            scope.create_function(|lua, name: String| {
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

        // Generic safe JSON / XML parsers (`legion.parse.json`, `legion.parse.xml`).
        api.set("parse", install_lua_parse(&lua)?)?;

        // Constrained read-only registry primitives (`legion.registry.read_string`, `enum_subkeys`).
        let registry = lua.create_table()?;
        registry.set(
            "read_string",
            scope.create_function(
                |_, (hive, path, value, wow64): (String, String, String, Option<String>)| {
                    let hive = RegistryHive::parse(&hive)
                        .ok_or_else(|| mlua::Error::runtime("unsupported registry hive"))?;
                    let wow64 = match wow64.as_deref() {
                        Some(raw) => RegistryWow64::parse(raw)
                            .ok_or_else(|| mlua::Error::runtime("unsupported wow64 view"))?,
                        None => RegistryWow64::Default,
                    };
                    host.borrow_mut()
                        .read_registry(hive, &path, &value, wow64)
                        .map_err(mlua::Error::external)
                },
            )?,
        )?;
        registry.set(
            "enum_subkeys",
            scope.create_function(
                |lua, (hive, path, values, wow64): (String, String, Table, Option<String>)| {
                    let hive = RegistryHive::parse(&hive)
                        .ok_or_else(|| mlua::Error::runtime("unsupported registry hive"))?;
                    let wow64 = match wow64.as_deref() {
                        Some(raw) => RegistryWow64::parse(raw)
                            .ok_or_else(|| mlua::Error::runtime("unsupported wow64 view"))?,
                        None => RegistryWow64::Default,
                    };
                    let mut requested = Vec::new();
                    for item in values.sequence_values::<String>() {
                        requested.push(item?);
                    }
                    let entries = host
                        .borrow_mut()
                        .enum_registry(hive, &path, &requested, wow64)
                        .map_err(mlua::Error::external)?;
                    let out = lua.create_table()?;
                    for (idx, entry) in entries.into_iter().enumerate() {
                        let row = lua.create_table()?;
                        row.set("name", entry.name)?;
                        let vals = lua.create_table()?;
                        for (k, v) in entry.values {
                            vals.set(k, v)?;
                        }
                        row.set("values", vals)?;
                        out.set(idx + 1, row)?;
                    }
                    Ok(out)
                },
            )?,
        )?;
        api.set("registry", registry)?;

        // Read-only view of plugin private KV storage during discovery.
        let storage = lua.create_table()?;
        storage.set(
            "get",
            scope.create_function(|lua, key: String| {
                match host.borrow_mut().storage_get(&key) {
                    Some(value) => json_to_lua(lua, &value),
                    None => Ok(Value::Nil),
                }
            })?,
        )?;
        storage.set(
            "keys",
            scope.create_function(|lua, ()| {
                let out = lua.create_table()?;
                for (idx, key) in host.borrow_mut().storage_keys().into_iter().enumerate() {
                    out.set(idx + 1, key)?;
                }
                Ok(out)
            })?,
        )?;
        storage.set(
            "set",
            scope.create_function(|_, (_k, _v): (String, Value)| -> mlua::Result<()> {
                Err(mlua::Error::runtime(
                    "legion.storage.set is not permitted during discovery",
                ))
            })?,
        )?;
        storage.set(
            "delete",
            scope.create_function(|_, _k: String| -> mlua::Result<()> {
                Err(mlua::Error::runtime(
                    "legion.storage.delete is not permitted during discovery",
                ))
            })?,
        )?;
        api.set("storage", storage)?;

        lua.globals().raw_set("legion", api)?;
        let exported: Value = lua
            .load(files[entry].as_slice())
            .set_mode(ChunkMode::Text)
            .set_name(entry)
            .eval()?;
        let callback: Function = match exported {
            Value::Function(func) => func,
            Value::Table(module) => module.get("discover")?,
            _ => {
                return Err(mlua::Error::runtime(
                    "discovery plugin must return a function or a module table with discover",
                ));
            }
        };
        callback.call::<()>(provider_id)
    })?;
    Ok(())
}
