use std::cell::RefCell;

use legion_common::plugin_discovery::Source;
use mlua::{ChunkMode, Function, StdLib, Value};

use crate::{PluginError, runtime::sandbox};

use super::{Files, Host, metadata};

pub(super) fn run(
    entry: &str,
    files: &Files,
    source: Source,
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
            "install_metadata",
            scope.create_function(|lua, path: String| {
                if !matches!(source, Source::Epic | Source::Ea) {
                    return Ok(None);
                }
                let mut host = host.borrow_mut();
                let Some(text) = host.read_text(&path).map_err(mlua::Error::external)? else {
                    return Ok(None);
                };
                match metadata::parse(source, &text) {
                    Ok(Some(install)) => {
                        let row = lua.create_table()?;
                        row.set("id", install.id)?;
                        row.set("title", install.title)?;
                        row.set("directory", install.directory)?;
                        row.set("executables", install.executables)?;
                        Ok(Some(row))
                    }
                    Ok(None) => Ok(None),
                    Err(message) => {
                        host.metadata_error(&path, message);
                        Ok(None)
                    }
                }
            })?,
        )?;
        api.set(
            "registered_installs",
            scope.create_function(|lua, ()| {
                let mut rows = Vec::new();
                if source == Source::Ubisoft {
                    for install in host
                        .borrow_mut()
                        .registered_installs()
                        .map_err(mlua::Error::external)?
                    {
                        let row = lua.create_table()?;
                        row.set("id", install.id)?;
                        row.set("directory", install.directory)?;
                        row.set("executable", install.executable)?;
                        rows.push(row);
                    }
                }
                Ok(rows)
            })?,
        )?;
        api.set(
            "candidate",
            scope.create_function(|_, (path, title, id): (String, String, Option<String>)| {
                host.borrow_mut()
                    .candidate(&path, &title, id.as_deref())
                    .map_err(mlua::Error::external)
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
        lua.globals().raw_set("legion", api)?;
        let callback: Function = lua
            .load(files[entry].as_slice())
            .set_mode(ChunkMode::Text)
            .set_name(entry)
            .eval()?;
        callback.call::<()>(source.as_str())
    })?;
    Ok(())
}
