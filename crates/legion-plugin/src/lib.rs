//! Lifecycle and execution of script plugins.

pub mod discovery;
pub mod parse;
mod runtime;
pub mod storage;

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::{self, Read},
    path::{Path, PathBuf},
};

use legion_common::{
    PluginInfo, Snapshot,
    plugin_discovery::{ProviderSpec, RegistryHint},
    plugin_ui::{UiActionValue, UiContribution, UiSlot},
};
use legion_plugin_sdk::{
    ControlAction, HOST_VERSION, Permission, RuntimeKind, Trigger, TrustTier,
    default_slots_for_kind,
};
use legion_trust::VerifiedPackage;
use serde::{Deserialize, Serialize};

use runtime::ExtensionRuntime;

const FILE_LIMIT: u64 = 64 * 1024;
const PLUGIN_LIMIT: usize = 16;

#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Toml(#[from] toml::de::Error),
    #[error(transparent)]
    Lua(#[from] mlua::Error),
    #[error("invalid plugin manifest")]
    InvalidManifest,
    #[error("invalid plugin UI action")]
    InvalidUiAction,
    #[error("unsupported plugin runtime: {0}")]
    UnsupportedRuntime(&'static str),
    #[error("too many plugin manifests")]
    TooManyPlugins,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    id: String,
    host_version: u16,
    #[serde(default)]
    runtime: RuntimeKind,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    events: Vec<Trigger>,
    #[serde(default)]
    ui_slots: Vec<UiSlot>,
    #[serde(default)]
    permissions: Vec<Permission>,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    trust_tier: TrustTier,
}

fn default_plugin_kind() -> String {
    "plugin".into()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginPackageManifest {
    pub id: String,
    pub version: String,
    pub host_version: u16,
    #[serde(default = "default_plugin_kind")]
    pub kind: String,
    #[serde(default)]
    pub runtime: RuntimeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<Trigger>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_slots: Vec<UiSlot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<Permission>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ProviderSpec>,
    #[serde(default)]
    pub trust_tier: TrustTier,
}

impl PluginPackageManifest {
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

    pub fn permission_names(&self) -> Vec<String> {
        self.permissions
            .iter()
            .map(|permission| permission_key(*permission).into())
            .collect()
    }

    pub fn slot_names(&self) -> Vec<String> {
        self.effective_ui_slots()
            .into_iter()
            .map(|slot| slot.as_str().into())
            .collect()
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

#[derive(Clone, Debug)]
pub struct PluginPackage {
    pub manifest: PluginPackageManifest,
    pub entry: String,
    pub source: Option<String>,
    pub files: discovery::Files,
    has_runtime: bool,
}

impl PluginPackage {
    pub fn from_verified(package: VerifiedPackage) -> Result<Self, PluginError> {
        let metadata = package.manifest();
        let loaded = Self::from_files(package.files(), Some(metadata.entry.as_str()))?;
        let manifest = &loaded.manifest;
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
            || metadata.declared_permissions != manifest.permission_names()
        {
            return Err(PluginError::InvalidManifest);
        }
        Ok(loaded)
    }

    pub fn from_files(
        files: &discovery::Files,
        entry_override: Option<&str>,
    ) -> Result<Self, PluginError> {
        let raw_manifest = files
            .get("manifest.toml")
            .ok_or(PluginError::InvalidManifest)?;
        let manifest_text =
            std::str::from_utf8(raw_manifest).map_err(|_| PluginError::InvalidManifest)?;
        let manifest: PluginPackageManifest = toml::from_str(manifest_text)?;
        if !matches!(
            manifest.kind.as_str(),
            "plugin" | "event" | "game_discovery"
        ) || manifest.host_version != HOST_VERSION
            || !valid_id(&manifest.id)
            || manifest.version.len() > 64
            || legion_trust::Version::parse(&manifest.version).is_err()
            || (manifest.events.is_empty()
                && manifest.ui_slots.is_empty()
                && manifest.providers.is_empty())
            || manifest.events.len() > 16
            || manifest.ui_slots.len() > 8
            || manifest.permissions.len() > 8
            || manifest
                .display_name()
                .is_some_and(|label| !legion_common::plugin_ui::valid_label(label))
        {
            return Err(PluginError::InvalidManifest);
        }
        let mut unique_permissions = BTreeSet::new();
        for permission in &manifest.permissions {
            if !unique_permissions.insert(permission_key(*permission)) {
                return Err(PluginError::InvalidManifest);
            }
        }
        if !manifest.providers.is_empty() {
            if !manifest
                .permissions
                .contains(&Permission::GameDiscoveryRead)
            {
                return Err(PluginError::InvalidManifest);
            }
            discovery::validate_providers(&manifest.providers)?;
        }
        let entry = entry_override
            .unwrap_or_else(|| manifest.entry_path())
            .to_owned();
        let expected_ext = match manifest.runtime {
            RuntimeKind::Lua => ".lua",
            RuntimeKind::Wasm => ".wasm",
        };
        if !entry.ends_with(expected_ext)
            || manifest
                .entry
                .as_deref()
                .is_some_and(|declared| declared != entry)
        {
            return Err(PluginError::InvalidManifest);
        }
        let raw_source = files.get(&entry).ok_or(PluginError::InvalidManifest)?;
        let ui_slots = manifest.effective_ui_slots();
        let (source, has_runtime) = match manifest.runtime {
            RuntimeKind::Lua => {
                if raw_source.len() as u64 > FILE_LIMIT {
                    return Err(PluginError::InvalidManifest);
                }
                let text = std::str::from_utf8(raw_source)
                    .map_err(|_| PluginError::InvalidManifest)?
                    .to_string();
                let wants_runtime = if manifest.providers.is_empty() || !manifest.events.is_empty()
                {
                    true
                } else if !ui_slots.is_empty() {
                    runtime::script_exports_ui(
                        manifest.runtime,
                        &manifest.id,
                        &text,
                        &manifest.permissions,
                        &ui_slots,
                        Some(files),
                    )?
                } else {
                    false
                };
                if wants_runtime {
                    // Validate syntax and sandbox loading up front.
                    let _ = runtime::load(
                        manifest.runtime,
                        &manifest.id,
                        &text,
                        &manifest.permissions,
                        &ui_slots,
                        storage::PluginStorage::default(),
                        Some(files.clone()),
                    )?;
                }
                (Some(text), wants_runtime)
            }
            RuntimeKind::Wasm => {
                if !manifest.events.is_empty() || !manifest.ui_slots.is_empty() {
                    return Err(PluginError::UnsupportedRuntime(manifest.runtime.as_str()));
                }
                (None, false)
            }
        };
        Ok(Self {
            manifest,
            entry,
            source,
            files: files.clone(),
            has_runtime,
        })
    }

    #[cfg(windows)]
    pub fn validate_directory(path: &Path) -> Result<PluginPackageManifest, PluginError> {
        let files = discovery::local::read_package(path)?;
        let package = Self::from_files(&files.contents, None)?;
        package.validate()?;
        Ok(package.manifest)
    }

    pub fn has_discovery(&self) -> bool {
        !self.manifest.providers.is_empty()
    }

    pub fn has_runtime(&self) -> bool {
        self.has_runtime
    }

    pub fn validate(&self) -> Result<(), PluginError> {
        for provider in &self.manifest.providers {
            self.run_discovery(&provider.id, &mut discovery::EmptyHost)?;
        }
        Ok(())
    }

    pub fn run_discovery(
        &self,
        provider_id: &str,
        host: &mut dyn discovery::Host,
    ) -> Result<(), PluginError> {
        if self.manifest.provider(provider_id).is_none() {
            return Err(PluginError::InvalidManifest);
        }
        discovery::run_entry(
            self.manifest.runtime,
            &self.entry,
            &self.files,
            provider_id,
            host,
        )
    }

    pub fn into_external(
        self,
        revision_key: String,
        storage: storage::PluginStorage,
    ) -> ExternalPlugin {
        ExternalPlugin {
            revision_key,
            package: self,
            storage,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExternalPlugin {
    pub revision_key: String,
    pub package: PluginPackage,
    pub storage: storage::PluginStorage,
}

struct LoadedPlugin {
    manifest: Manifest,
    runtime: Box<dyn ExtensionRuntime>,
    ui: Vec<UiContribution>,
    external_key: Option<String>,
}

pub struct Manager {
    root: Option<PathBuf>,
    loaded: BTreeMap<String, LoadedPlugin>,
    catalog: BTreeMap<String, Manifest>,
    log: VecDeque<String>,
    disabled: BTreeSet<String>,
}

pub struct RunResult {
    pub actions: Vec<(String, ControlAction)>,
    pub disabled: Vec<String>,
}

impl Manager {
    pub fn new(root: Option<PathBuf>) -> Result<Self, PluginError> {
        let mut manager = Self {
            root,
            loaded: BTreeMap::new(),
            catalog: BTreeMap::new(),
            log: VecDeque::new(),
            disabled: BTreeSet::new(),
        };
        manager.reload()?;
        Ok(manager)
    }

    pub fn reload(&mut self) -> Result<Vec<String>, PluginError> {
        let Some(root) = &self.root else {
            return Ok(Vec::new());
        };
        let mut paths = Vec::new();
        for entry in root.read_dir()? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && entry.path().extension().is_some_and(|ext| ext == "toml")
            {
                paths.push(entry.path());
                if paths.len() > PLUGIN_LIMIT {
                    return Err(PluginError::TooManyPlugins);
                }
            }
        }
        paths.sort_unstable();
        let mut updated = BTreeMap::new();
        let mut catalog = BTreeMap::new();
        for path in paths {
            let manifest = read_manifest(&path)?;
            catalog.insert(manifest.id.clone(), manifest.clone());
            if manifest.enabled && !self.disabled.contains(&manifest.id) {
                let source = bounded_text(&entry_path(&path, manifest.runtime))?;
                let runtime = runtime::load(
                    manifest.runtime,
                    &manifest.id,
                    &source,
                    &manifest.permissions,
                    &manifest.ui_slots,
                    storage::PluginStorage::default(),
                    None,
                )?;
                updated.insert(
                    manifest.id.clone(),
                    LoadedPlugin {
                        manifest,
                        runtime,
                        ui: Vec::new(),
                        external_key: None,
                    },
                );
            }
        }
        let mut released = Vec::new();
        // Preserve active external (installed/local) plugins while replacing dev-root plugins.
        let mut next = BTreeMap::new();
        for (id, plugin) in std::mem::take(&mut self.loaded) {
            if plugin.external_key.is_some() && !updated.contains_key(&id) {
                next.insert(id, plugin);
            } else {
                released.push(id);
            }
        }
        next.extend(updated);
        self.loaded = next;
        self.catalog = catalog;
        self.note(format!("已重载插件（{} 个启用）", self.loaded.len()));
        Ok(released)
    }

    pub fn sync_external(&mut self, external: Vec<ExternalPlugin>) -> Vec<String> {
        let mut desired = BTreeMap::new();
        for plugin in external {
            desired.insert(plugin.package.manifest.id.clone(), plugin);
        }
        let mut released = Vec::new();
        self.loaded.retain(|id, loaded| {
            let Some(current_key) = &loaded.external_key else {
                return true;
            };
            match desired.get(id) {
                Some(next) if next.revision_key == *current_key => true,
                _ => {
                    released.push(id.clone());
                    false
                }
            }
        });
        for (id, plugin) in desired {
            if self.loaded.contains_key(&id) {
                continue;
            }
            let Some(source) = plugin.package.source else {
                continue;
            };
            let manifest = Manifest {
                id: plugin.package.manifest.id.clone(),
                host_version: plugin.package.manifest.host_version,
                runtime: plugin.package.manifest.runtime,
                title: plugin
                    .package
                    .manifest
                    .display_name()
                    .map(ToOwned::to_owned),
                events: plugin.package.manifest.events.clone(),
                ui_slots: plugin.package.manifest.effective_ui_slots(),
                permissions: plugin.package.manifest.permissions.clone(),
                enabled: true,
                trust_tier: plugin.package.manifest.trust_tier,
            };
            match runtime::load(
                manifest.runtime,
                &manifest.id,
                &source,
                &manifest.permissions,
                &manifest.ui_slots,
                plugin.storage,
                Some(plugin.package.files),
            ) {
                Ok(runtime) => {
                    self.loaded.insert(
                        id.clone(),
                        LoadedPlugin {
                            manifest,
                            runtime,
                            ui: Vec::new(),
                            external_key: Some(plugin.revision_key),
                        },
                    );
                    self.note(format!("{id} 已启用"));
                }
                Err(error) => {
                    tracing::warn!(plugin = %id, %error, "failed to load packaged event plugin");
                    self.note(format!("{id} 加载失败"));
                }
            }
        }
        released
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<Vec<String>, PluginError> {
        let root = self.root.as_ref().ok_or(PluginError::InvalidManifest)?;
        if !valid_id(id)
            || !root
                .join(format!("{id}.toml"))
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_file())
        {
            return Err(PluginError::InvalidManifest);
        }
        if enabled {
            let path = root.join(format!("{id}.toml"));
            let manifest = read_manifest(&path)?;
            if !manifest.enabled {
                return Err(PluginError::InvalidManifest);
            }
            let source = bounded_text(&entry_path(&path, manifest.runtime))?;
            let runtime = runtime::load(
                manifest.runtime,
                id,
                &source,
                &manifest.permissions,
                &manifest.ui_slots,
                storage::PluginStorage::default(),
                None,
            )?;
            self.catalog.insert(id.into(), manifest.clone());
            self.disabled.remove(id);
            let replaced = self
                .loaded
                .insert(
                    id.into(),
                    LoadedPlugin {
                        manifest,
                        runtime,
                        ui: Vec::new(),
                        external_key: None,
                    },
                )
                .is_some();
            self.note(format!("{id} 已启用"));
            Ok(if replaced {
                vec![id.into()]
            } else {
                Vec::new()
            })
        } else {
            self.disabled.insert(id.into());
            self.loaded.remove(id);
            self.note(format!("{id} 已停用"));
            Ok(vec![id.into()])
        }
    }

    pub fn take_dirty_storage(&mut self) -> Vec<(String, storage::PluginStorage)> {
        let mut dirty = Vec::new();
        for (id, plugin) in &mut self.loaded {
            if let Some(snapshot) = plugin.runtime.take_dirty_storage() {
                dirty.push((id.clone(), snapshot));
            }
        }
        dirty
    }

    pub fn enabled(&self) -> Vec<String> {
        self.loaded.keys().cloned().collect()
    }

    pub fn ui_contributions(&self) -> Vec<UiContribution> {
        self.loaded
            .values()
            .flat_map(|plugin| plugin.ui.iter().cloned())
            .collect()
    }

    pub fn refresh_ui(&mut self, state: &Snapshot) -> Vec<String> {
        let mut disabled = Vec::new();
        self.loaded.retain(|id, plugin| {
            if plugin.manifest.ui_slots.is_empty() {
                plugin.ui.clear();
                return true;
            }
            match plugin.runtime.render_ui(state) {
                Ok(views) => {
                    plugin.ui = views;
                    true
                }
                Err(error) => {
                    tracing::warn!(plugin = %id, %error, "disabled plugin after render_ui failure");
                    disabled.push(id.clone());
                    false
                }
            }
        });
        self.disabled.extend(disabled.iter().cloned());
        for id in &disabled {
            self.note(format!("{id} UI 渲染失败，插件已停用"));
        }
        disabled
    }

    pub fn dispatch_ui_action(
        &mut self,
        plugin_id: &str,
        view_id: &str,
        control_id: &str,
        value: &UiActionValue,
        state: &Snapshot,
    ) -> Result<RunResult, PluginError> {
        let Some(plugin) = self.loaded.get_mut(plugin_id) else {
            return Err(PluginError::InvalidUiAction);
        };
        let valid_target = plugin.ui.iter().any(|view| {
            view.id == view_id
                && view
                    .controls
                    .iter()
                    .any(|control| control.id() == control_id)
        });
        if !valid_target {
            return Err(PluginError::InvalidUiAction);
        }
        match plugin
            .runtime
            .on_ui_action(view_id, control_id, value, state)
        {
            Ok(proposed) => {
                let actions: Vec<_> = proposed
                    .into_iter()
                    .map(|action| (plugin_id.to_string(), action))
                    .collect();
                if !actions.is_empty() {
                    self.note(format!("{plugin_id} 响应界面操作（{control_id}）"));
                }
                Ok(RunResult {
                    actions,
                    disabled: Vec::new(),
                })
            }
            Err(error) => {
                tracing::warn!(plugin = %plugin_id, control = %control_id, %error, "disabled plugin after UI action failure");
                self.loaded.remove(plugin_id);
                self.disabled.insert(plugin_id.into());
                self.note(format!("{plugin_id} 界面操作失败，插件已停用"));
                Ok(RunResult {
                    actions: Vec::new(),
                    disabled: vec![plugin_id.into()],
                })
            }
        }
    }

    pub fn inventory(&self) -> Option<Vec<PluginInfo>> {
        self.root.as_ref().map(|_| {
            self.catalog
                .values()
                .map(|manifest| PluginInfo {
                    id: manifest.id.clone(),
                    trust_tier: Some("development".into()),
                    enabled: self.loaded.contains_key(&manifest.id),
                    can_enable: manifest.enabled,
                    permissions: manifest
                        .permissions
                        .iter()
                        .map(|permission| permission_label(*permission).into())
                        .collect(),
                })
                .collect()
        })
    }

    pub fn log(&self) -> Vec<String> {
        self.log.iter().rev().cloned().collect()
    }

    fn note(&mut self, text: String) {
        if self.log.back() == Some(&text) {
            return;
        }
        if self.log.len() == 24 {
            self.log.pop_front();
        }
        self.log.push_back(text);
    }

    pub fn wants_temperature(&self) -> bool {
        self.loaded
            .values()
            .any(|plugin| plugin.manifest.events.contains(&Trigger::Temperature))
    }

    pub fn run(&mut self, trigger: Trigger, state: &Snapshot) -> RunResult {
        let mut actions = Vec::new();
        let mut disabled = Vec::new();
        self.loaded.retain(|id, plugin| {
            if !plugin.manifest.events.contains(&trigger) {
                return true;
            }
            match plugin.runtime.on_event(trigger, state) {
                Ok(proposed) => {
                    actions.extend(proposed.into_iter().map(|action| (id.clone(), action)));
                    true
                }
                Err(error) => {
                    tracing::warn!(plugin = %id, %error, "disabled Lua plugin after callback failure");
                    disabled.push(id.clone());
                    false
                }
            }
        });
        self.disabled.extend(disabled.iter().cloned());
        for id in &disabled {
            self.note(format!("{id} 回调失败，插件已停用"));
        }
        for (id, _) in &actions {
            self.note(format!("{id} 提交了硬件操作（{}）", trigger.as_str()));
        }
        RunResult { actions, disabled }
    }
}

pub fn permission_key(permission: Permission) -> &'static str {
    match permission {
        Permission::ReadState => "read_state",
        Permission::SetPerformance => "set_performance",
        Permission::SetConservation => "set_conservation",
        Permission::GameDiscoveryRead => "game_discovery_read",
    }
}

pub fn permission_label(permission: Permission) -> &'static str {
    match permission {
        Permission::ReadState => "读取设备状态",
        Permission::SetPerformance => "切换性能模式",
        Permission::SetConservation => "切换电池养护",
        Permission::GameDiscoveryRead => "读取获准的游戏库",
    }
}

fn entry_path(manifest_path: &Path, runtime: RuntimeKind) -> PathBuf {
    match runtime {
        RuntimeKind::Lua => manifest_path.with_extension("lua"),
        RuntimeKind::Wasm => manifest_path.with_extension("wasm"),
    }
}

fn read_manifest(path: &Path) -> Result<Manifest, PluginError> {
    let manifest: Manifest = toml::from_str(&bounded_text(path)?)?;
    if manifest.runtime != RuntimeKind::Lua {
        return Err(PluginError::UnsupportedRuntime(manifest.runtime.as_str()));
    }
    if manifest.host_version != HOST_VERSION
        || !valid_id(&manifest.id)
        || path.file_stem().and_then(|stem| stem.to_str()) != Some(manifest.id.as_str())
        || (manifest.events.is_empty() && manifest.ui_slots.is_empty())
        || manifest.events.len() > 16
        || manifest.ui_slots.len() > 8
        || manifest.permissions.len() > 4
        || manifest.trust_tier != TrustTier::Development
        || manifest
            .title
            .as_deref()
            .is_some_and(|title| !legion_common::plugin_ui::valid_label(title))
    {
        return Err(PluginError::InvalidManifest);
    }
    Ok(manifest)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn bounded_text(path: &Path) -> io::Result<String> {
    if !path.symlink_metadata()?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "plugin file must be a regular file",
        ));
    }
    let mut source = String::new();
    std::fs::File::open(path)?
        .take(FILE_LIMIT + 1)
        .read_to_string(&mut source)?;
    if source.len() as u64 > FILE_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "plugin file exceeds 64 KiB",
        ));
    }
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use legion_common::PerformanceMode;

    #[test]
    fn manager_loads_ui_plugin_dispatches_action_and_clears_ui_when_disabled() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "legion-plugin-ui-test-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("quick-ui.toml"),
            r#"
id = "quick-ui"
host_version = 3
enabled = true
ui_slots = ["sidebar", "dashboard"]
permissions = ["read_state", "set_performance"]
"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("quick-ui.lua"),
            r#"
local clicks = 0
return {
    render_ui = function(state)
        return {
            {
                id = "panel",
                slot = "sidebar",
                title = "测试面板",
                icon = "spark",
                controls = {
                    { kind = "button", id = "quiet", label = "切换安静" },
                    { kind = "text", id = "count", label = "点击次数", text = tostring(clicks) },
                }
            },
            {
                id = "card",
                slot = "dashboard",
                title = "首页卡片",
                controls = {
                    { kind = "badge", id = "mode", label = state.performance_mode or "unknown", tone = "accent" }
                }
            }
        }
    end,
    on_ui_action = function(control_id, _value, _state)
        if control_id == "quiet" then
            clicks = clicks + 1
            legion.set_performance("quiet")
        end
    end,
}
"#,
        )
        .unwrap();

        let state = Snapshot {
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
        };
        let mut manager = Manager::new(Some(dir.clone())).unwrap();
        assert!(manager.refresh_ui(&state).is_empty());
        assert_eq!(manager.ui_contributions().len(), 2);

        let result = manager
            .dispatch_ui_action(
                "quick-ui",
                "panel",
                "quiet",
                &UiActionValue::Trigger,
                &state,
            )
            .unwrap();
        assert!(result.disabled.is_empty());
        assert_eq!(
            result.actions,
            vec![(
                "quick-ui".into(),
                ControlAction::Performance {
                    mode: PerformanceMode::Quiet
                }
            )]
        );
        assert!(manager.refresh_ui(&state).is_empty());
        assert!(matches!(
            &manager.ui_contributions()[0].controls[1],
            legion_common::plugin_ui::UiControl::Text { text, .. } if text == "1"
        ));

        manager.set_enabled("quick-ui", false).unwrap();
        assert!(manager.ui_contributions().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn packaged_event_plugin_syncs_into_manager_without_dev_root() {
        let mut files = discovery::Files::new();
        files.insert(
            "manifest.toml".into(),
            r#"
id = "packaged-quick"
version = "1.0.0"
host_version = 3
kind = "event"
title = "快捷控制"
ui_slots = ["sidebar"]
permissions = ["read_state", "set_performance"]
"#
            .as_bytes()
            .to_vec(),
        );
        files.insert(
            "plugin.lua".into(),
            r#"
return {
    render_ui = function(state)
        return {
            id = "main",
            slot = "sidebar",
            title = "快捷控制",
            controls = {
                { kind = "badge", id = "m", label = state.performance_mode or "balanced", tone = "accent" }
            }
        }
    end,
}
"#
            .as_bytes()
            .to_vec(),
        );
        let package = PluginPackage::from_files(&files, None).unwrap();
        assert_eq!(package.manifest.id, "packaged-quick");
        assert_eq!(package.manifest.display_name(), Some("快捷控制"));
        assert!(package.has_runtime());
        assert!(!package.has_discovery());

        let state = Snapshot {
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
        };
        let mut manager = Manager::new(None).unwrap();
        assert!(
            manager
                .sync_external(vec![
                    package.into_external("rev1".into(), storage::PluginStorage::default())
                ])
                .is_empty()
        );
        assert!(manager.refresh_ui(&state).is_empty());
        assert_eq!(manager.ui_contributions().len(), 1);
        assert_eq!(manager.enabled(), vec!["packaged-quick".to_string()]);

        let released = manager.sync_external(Vec::new());
        assert_eq!(released, vec!["packaged-quick".to_string()]);
        assert!(manager.ui_contributions().is_empty());
    }

    #[test]
    fn unified_plugin_package_supports_discovery_ui_and_events_together() {
        let mut files = discovery::Files::new();
        files.insert(
            "manifest.toml".into(),
            r#"
id = "hybrid-scanner"
version = "1.0.0"
host_version = 3
kind = "plugin"
name = "全能发现与控制"
events = ["startup"]
ui_slots = ["game_scheduler.discovery", "automation"]
permissions = ["read_state", "game_discovery_read"]

[[providers]]
id = "gog"
label = "GOG Galaxy"
default_enabled = true
file_extensions = ["json"]
"#
            .as_bytes()
            .to_vec(),
        );
        files.insert(
            "plugin.lua".into(),
            r#"
return {
    discover = function(provider_id)
        if provider_id ~= "gog" then return end
        local enabled = legion.storage.get("gog_enabled")
        if enabled == false then return end
    end,
    render_ui = function()
        return {
            id = "scanner-settings",
            slot = "game_scheduler.discovery",
            title = "GOG 扫描设置",
            controls = {
                { kind = "toggle", id = "gog_enabled", label = "启用 GOG 扫描", value = legion.storage.get("gog_enabled") ~= false },
            }
        }
    end,
    on_ui_action = function(control_id, value)
        if control_id == "gog_enabled" then
            legion.storage.set("gog_enabled", value)
        end
    end,
    on_event = function() end,
}
"#
            .as_bytes()
            .to_vec(),
        );

        let package = PluginPackage::from_files(&files, None).unwrap();
        assert!(package.has_discovery());
        assert!(package.has_runtime());
        package.validate().unwrap();

        let state = Snapshot {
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
        };
        let mut manager = Manager::new(None).unwrap();
        manager.sync_external(vec![
            package.into_external("hybrid:1".into(), storage::PluginStorage::default()),
        ]);
        assert!(manager.refresh_ui(&state).is_empty());
        assert_eq!(manager.ui_contributions().len(), 1);
        assert_eq!(
            manager.ui_contributions()[0].slot,
            UiSlot::GameSchedulerDiscovery
        );
    }
}
