//! Load verified, read-only discovery plugins behind a runtime-agnostic host boundary.

use std::{collections::BTreeMap, io};

#[cfg(windows)]
use std::path::Path;

use legion_common::plugin_discovery::{RegisteredInstall, Source};
use legion_plugin_sdk::{
    HOST_VERSION, Permission, RuntimeKind, TrustTier, UiSlot, default_slots_for_kind,
};
use legion_trust::VerifiedPackage;
use serde::{Deserialize, Serialize};

use crate::PluginError;

pub type Files = BTreeMap<String, Vec<u8>>;

mod lua;
mod metadata;
mod wasm;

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
    #[serde(default)]
    pub runtime: RuntimeKind,
    #[serde(default)]
    pub entry: Option<String>,
    pub trust_tier: TrustTier,
    pub permissions: Vec<Permission>,
    pub sources: Vec<Source>,
    #[serde(default)]
    pub ui_slots: Vec<UiSlot>,
}

impl Manifest {
    pub fn entry_path(&self) -> &str {
        self.entry
            .as_deref()
            .unwrap_or_else(|| self.runtime.default_entry())
    }

    pub fn effective_ui_slots(&self) -> Vec<UiSlot> {
        if self.ui_slots.is_empty() {
            default_slots_for_kind(&self.kind)
        } else {
            self.ui_slots.clone()
        }
    }
}

/// Runtime-agnostic execution interface for discovery plugins (Lua now, Wasm in Phase 3).
pub trait DiscoveryRuntime {
    fn manifest(&self) -> &Manifest;
    fn validate(&self) -> Result<(), PluginError>;
    fn run(&self, source: Source, host: &mut dyn Host) -> Result<(), PluginError>;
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
            || metadata.runtime_kind() != manifest.runtime.as_str()
            || metadata.trust_tier != tier
            || metadata.declared_permissions != ["game_discovery_read"]
        {
            return Err(PluginError::InvalidManifest);
        }
        Ok(script)
    }

    pub fn from_files(files: Files, entry: &str) -> Result<Self, PluginError> {
        let manifest = parse_manifest(&files)?;
        let expected_ext = match manifest.runtime {
            RuntimeKind::Lua => ".lua",
            RuntimeKind::Wasm => ".wasm",
        };
        if !entry.ends_with(expected_ext)
            || manifest
                .entry
                .as_deref()
                .is_some_and(|declared| declared != entry)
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

    pub fn from_files_auto(files: Files) -> Result<Self, PluginError> {
        let entry = parse_manifest(&files)?.entry_path().to_owned();
        Self::from_files(files, &entry)
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    #[cfg(windows)]
    pub fn validate_directory(path: &Path) -> Result<Manifest, PluginError> {
        let files = local::read_package(path)?;
        let script = Self::from_files_auto(files.contents)?;
        script.validate()?;
        Ok(script.manifest)
    }

    pub fn validate(&self) -> Result<(), PluginError> {
        for source in &self.manifest.sources {
            self.run(*source, &mut EmptyHost)?;
        }
        Ok(())
    }

    pub fn run(&self, source: Source, host: &mut dyn Host) -> Result<(), PluginError> {
        if !self.manifest.sources.contains(&source) {
            return Err(PluginError::InvalidManifest);
        }
        match self.manifest.runtime {
            RuntimeKind::Lua => lua::run(&self.entry, &self.files, source, host),
            RuntimeKind::Wasm => wasm::run(&self.entry, &self.files, source, host),
        }
    }
}

impl DiscoveryRuntime for Script {
    fn manifest(&self) -> &Manifest {
        self.manifest()
    }

    fn validate(&self) -> Result<(), PluginError> {
        self.validate()
    }

    fn run(&self, source: Source, host: &mut dyn Host) -> Result<(), PluginError> {
        self.run(source, host)
    }
}

fn parse_manifest(files: &Files) -> Result<Manifest, PluginError> {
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
    {
        return Err(PluginError::InvalidManifest);
    }
    Ok(manifest)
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
