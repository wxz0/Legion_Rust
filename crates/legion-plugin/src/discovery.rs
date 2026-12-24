//! Load verified, read-only discovery plugins behind a runtime-agnostic host boundary.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

use legion_common::{
    plugin_discovery::{
        MAX_PROVIDERS_PER_PLUGIN, ProviderSpec, RegistryHint, RegistryHive, RegistrySubkey,
        RegistryWow64, valid_provider_id, validate_registry_hint,
    },
    plugin_ui::valid_label,
};
use legion_plugin_sdk::{
    HOST_VERSION, Permission, RuntimeKind, TrustTier, UiSlot, default_slots_for_kind,
};
use legion_trust::VerifiedPackage;
use serde::{Deserialize, Serialize};

use crate::PluginError;

pub type Files = BTreeMap<String, Vec<u8>>;

mod lua;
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub trust_tier: TrustTier,
    pub permissions: Vec<Permission>,
    #[serde(default)]
    pub providers: Vec<ProviderSpec>,
    #[serde(default)]
    pub ui_slots: Vec<UiSlot>,
}

impl Manifest {
    pub fn display_name(&self) -> Option<&str> {
        self.name.as_deref().or(self.title.as_deref())
    }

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

    pub fn provider(&self, id: &str) -> Option<&ProviderSpec> {
        self.providers.iter().find(|provider| provider.id == id)
    }

    pub fn all_registry_hints(&self) -> Vec<RegistryHint> {
        self.providers
            .iter()
            .flat_map(ProviderSpec::all_registry_hints)
            .collect()
    }

    pub fn declared_registry_summaries(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for hint in self.all_registry_hints() {
            if seen.insert(hint.canonical_key()) {
                out.push(hint.display_summary());
            }
        }
        out
    }

    pub fn declared_registry_canonical(&self) -> Vec<String> {
        let mut keys = self
            .all_registry_hints()
            .into_iter()
            .map(|hint| hint.canonical_key())
            .collect::<Vec<_>>();
        keys.sort();
        keys.dedup();
        keys
    }

    pub fn declared_well_known_roots(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for provider in &self.providers {
            for root in &provider.well_known_roots {
                let normalized = root.trim().replace('/', "\\");
                if seen.insert(normalized.to_ascii_lowercase()) {
                    out.push(normalized);
                }
            }
        }
        out
    }
}

/// Runtime-agnostic execution interface for discovery plugins (Lua now, Wasm in Phase 3).
pub trait DiscoveryRuntime {
    fn manifest(&self) -> &Manifest;
    fn validate(&self) -> Result<(), PluginError>;
    fn run(&self, provider_id: &str, host: &mut dyn Host) -> Result<(), PluginError>;
}

pub struct Script {
    manifest: Manifest,
    entry: String,
    files: Files,
}

/// All paths and registry queries exposed to a script go through the ordinary-user host
/// and its approved capability grants.
pub trait Host {
    fn roots(&mut self) -> io::Result<Vec<String>>;
    fn approve_root(&mut self, path: &str) -> io::Result<bool>;
    fn read_text(&mut self, path: &str) -> io::Result<Option<String>>;
    fn list_files(&mut self, directory: &str) -> io::Result<Vec<String>>;
    fn read_registry(
        &mut self,
        _hive: RegistryHive,
        _path: &str,
        _value: &str,
        _wow64: RegistryWow64,
    ) -> io::Result<Option<String>> {
        Ok(None)
    }
    fn enum_registry(
        &mut self,
        _hive: RegistryHive,
        _path: &str,
        _values: &[String],
        _wow64: RegistryWow64,
    ) -> io::Result<Vec<RegistrySubkey>> {
        Ok(Vec::new())
    }
    fn storage_get(&mut self, _key: &str) -> Option<serde_json::Value> {
        None
    }
    fn storage_keys(&mut self) -> Vec<String> {
        Vec::new()
    }
    fn metadata_error(&mut self, _path: &str, _message: &str) {}
    /// A verified candidate identifies the executable declared by the provider, subject to host checks.
    fn candidate(
        &mut self,
        path: &str,
        title: &str,
        platform_id: Option<&str>,
        verified: bool,
    ) -> io::Result<bool>;
    /// Register an exclusion only within this provider's approved paths.
    fn exclude(&mut self, _path: &str) -> io::Result<bool> {
        Ok(false)
    }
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

    pub fn files(&self) -> &Files {
        &self.files
    }

    pub fn validate(&self) -> Result<(), PluginError> {
        for provider in &self.manifest.providers {
            self.run(&provider.id, &mut EmptyHost)?;
        }
        Ok(())
    }

    pub fn run(&self, provider_id: &str, host: &mut dyn Host) -> Result<(), PluginError> {
        if self.manifest.provider(provider_id).is_none() {
            return Err(PluginError::InvalidManifest);
        }
        run_entry(
            self.manifest.runtime,
            &self.entry,
            &self.files,
            provider_id,
            host,
        )
    }
}

pub(crate) fn run_entry(
    runtime: RuntimeKind,
    entry: &str,
    files: &Files,
    provider_id: &str,
    host: &mut dyn Host,
) -> Result<(), PluginError> {
    match runtime {
        RuntimeKind::Lua => lua::run(entry, files, provider_id, host),
        RuntimeKind::Wasm => wasm::run(entry, files, provider_id, host),
    }
}

impl DiscoveryRuntime for Script {
    fn manifest(&self) -> &Manifest {
        self.manifest()
    }

    fn validate(&self) -> Result<(), PluginError> {
        self.validate()
    }

    fn run(&self, provider_id: &str, host: &mut dyn Host) -> Result<(), PluginError> {
        self.run(provider_id, host)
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
        || manifest.providers.is_empty()
        || manifest.providers.len() > MAX_PROVIDERS_PER_PLUGIN
        || manifest
            .display_name()
            .is_some_and(|label| !valid_label(label))
    {
        return Err(PluginError::InvalidManifest);
    }
    validate_providers(&manifest.providers)?;
    Ok(manifest)
}

pub(crate) fn validate_providers(providers: &[ProviderSpec]) -> Result<(), PluginError> {
    if providers.len() > MAX_PROVIDERS_PER_PLUGIN {
        return Err(PluginError::InvalidManifest);
    }
    let mut seen_providers = BTreeSet::new();
    for provider in providers {
        if !valid_provider_id(&provider.id)
            || !seen_providers.insert(provider.id.as_str())
            || !valid_label(&provider.label)
            || provider.file_extensions.len() > 16
            || provider.well_known_roots.len() > 16
            || provider.registry_hints.len() > 16
            || provider.registry_enum_hints.len() > 16
        {
            return Err(PluginError::InvalidManifest);
        }
        for ext in &provider.file_extensions {
            if ext.is_empty()
                || ext.len() > 16
                || !ext
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            {
                return Err(PluginError::InvalidManifest);
            }
        }
        for root in &provider.well_known_roots {
            let trimmed = root.trim();
            if trimmed.is_empty()
                || trimmed.len() > 256
                || trimmed.chars().any(char::is_control)
                || trimmed.contains("..")
            {
                return Err(PluginError::InvalidManifest);
            }
        }
        for hint in provider.all_registry_hints() {
            if validate_registry_hint(&hint).is_err() {
                return Err(PluginError::InvalidManifest);
            }
        }
    }
    Ok(())
}

pub(crate) struct EmptyHost;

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
        _verified: bool,
    ) -> io::Result<bool> {
        Ok(false)
    }
}
