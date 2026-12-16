//! Load verified, read-only discovery scripts into a bounded Lua sandbox.

use std::{cell::RefCell, collections::BTreeMap, io};

#[cfg(windows)]
use std::path::Path;

use legion_common::plugin_discovery::{RegisteredInstall, Source};
use legion_plugin_sdk::{HOST_VERSION, Permission, TrustTier};
use legion_trust::VerifiedPackage;
use mlua::{ChunkMode, Function, StdLib, Value};
use serde::{Deserialize, Serialize};

use crate::{PluginError, runtime::sandbox};

pub type Files = BTreeMap<String, Vec<u8>>;

mod metadata;

#[cfg(windows)]
pub mod local;
#[cfg(test)]
mod tests;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub version: String,
    pub host_version: u16,
    pub kind: String,
    pub trust_tier: TrustTier,
    pub permissions: Vec<Permission>,
    pub sources: Vec<Source>,
}

pub struct Script {
    manifest: Manifest,
    entry: String,
    files: Files,
}

/// All paths exposed to a script go through the ordinary-user host and its source grant.
pub trait Host {
    fn roots(&mut self) -> io::Result<Vec<String>>;
    fn approve_root(&mut self, path: &str) -> io::Result<bool>;
    fn read_text(&mut self, path: &str) -> io::Result<Option<String>>;
    fn list_files(&mut self, directory: &str) -> io::Result<Vec<String>>;
    fn registered_installs(&mut self) -> io::Result<Vec<RegisteredInstall>> {
        Ok(Vec::new())
    }
    fn metadata_error(&mut self, _path: &str, _message: &str) {}
    fn candidate(&mut self, path: &str, title: &str, platform_id: Option<&str>)
    -> io::Result<bool>;
}

impl Script {
    pub fn verified(package: VerifiedPackage) -> Result<Self, PluginError> {
        let metadata = package.manifest();
        let script = Self::from_files(package.files().clone(), &metadata.entry)?;
        let manifest = &script.manifest;
        let tier = match manifest.trust_tier {
            TrustTier::Official => "official",
            TrustTier::Community => "community",
            TrustTier::Development => return Err(PluginError::InvalidManifest),
        };
        if metadata.id != manifest.id
            || metadata.version != manifest.version
            || metadata.host_version != u32::from(manifest.host_version)
            || metadata.kind != manifest.kind
            || metadata.trust_tier != tier
            || metadata.declared_permissions != ["game_discovery_read"]
        {
            return Err(PluginError::InvalidManifest);
        }
        Ok(script)
    }

    pub fn from_files(files: Files, entry: &str) -> Result<Self, PluginError> {
        let bytes = files
            .get("manifest.toml")
            .ok_or(PluginError::InvalidManifest)?;
        let text = std::str::from_utf8(bytes).map_err(|_| PluginError::InvalidManifest)?;
        let manifest: Manifest = toml::from_str(text)?;
        if !legion_trust::is_plugin_id(&manifest.id)
            || manifest.version.len() > 64
            || legion_trust::Version::parse(&manifest.version).is_err()
            || manifest.host_version != HOST_VERSION
            || manifest.kind != "game_discovery"
            || manifest.permissions != [Permission::GameDiscoveryRead]
            || manifest.sources.is_empty()
            || manifest.sources.len() > 5
            || !files.contains_key(entry)
        {
            return Err(PluginError::InvalidManifest);
        }
        Ok(Self {
            manifest,
            entry: entry.into(),
            files,
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    #[cfg(windows)]
    pub fn validate_directory(path: &Path) -> Result<Manifest, PluginError> {
        let files = local::read_package(path)?;
        let script = Self::from_files(files.contents, "plugin.lua")?;
        script.validate()?;
        Ok(script.manifest)
    }

    pub fn validate(&self) -> Result<(), PluginError> {
        for source in &self.manifest.sources {
            self.run(*source, &mut EmptyHost)?;
        }
        Ok(())
    }

    pub fn run(&self, source: Source, host: &mut impl Host) -> Result<(), PluginError> {
        if !self.manifest.sources.contains(&source) {
            return Err(PluginError::InvalidManifest);
        }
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
                scope.create_function(
                    |_, (path, title, id): (String, String, Option<String>)| {
                        host.borrow_mut()
                            .candidate(&path, &title, id.as_deref())
                            .map_err(mlua::Error::external)
                    },
                )?,
            )?;
            api.set(
                "include",
                scope.create_function(|lua, name: String| {
                    if !name.starts_with("lib/") || !name.ends_with(".lua") {
                        return Err(mlua::Error::runtime("invalid plugin module path"));
                    }
                    let bytes = self
                        .files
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
                .load(self.files[self.entry.as_str()].as_slice())
                .set_mode(ChunkMode::Text)
                .set_name(&self.entry)
                .eval()?;
            callback.call::<()>(source.as_str())
        })?;
        Ok(())
    }
}

struct EmptyHost;

impl Host for EmptyHost {
    fn roots(&mut self) -> io::Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn approve_root(&mut self, _path: &str) -> io::Result<bool> {
        Ok(false)
    }

    fn read_text(&mut self, _path: &str) -> io::Result<Option<String>> {
        Ok(None)
    }

    fn list_files(&mut self, _directory: &str) -> io::Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn candidate(
        &mut self,
        _path: &str,
        _title: &str,
        _platform_id: Option<&str>,
    ) -> io::Result<bool> {
        Ok(false)
    }
}
