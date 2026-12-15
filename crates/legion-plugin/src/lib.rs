//! Lifecycle and execution of script plugins.

mod runtime;

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read},
    path::{Path, PathBuf},
};

use legion_common::Snapshot;
use legion_plugin_sdk::{ControlAction, HOST_VERSION, Permission, Trigger};
use serde::Deserialize;

use runtime::Runtime;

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
    #[error("too many plugin manifests")]
    TooManyPlugins,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    id: String,
    host_version: u16,
    events: Vec<Trigger>,
    #[serde(default)]
    permissions: Vec<Permission>,
    #[serde(default)]
    enabled: bool,
}

pub struct Manager {
    root: Option<PathBuf>,
    loaded: BTreeMap<String, (Manifest, Runtime)>,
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
        for path in paths {
            let manifest = read_manifest(&path)?;
            if manifest.enabled && !self.disabled.contains(&manifest.id) {
                let source = bounded_text(&path.with_extension("lua"))?;
                let runtime = Runtime::load(&manifest.id, &source, &manifest.permissions)?;
                updated.insert(manifest.id.clone(), (manifest, runtime));
            }
        }
        let released = self.loaded.keys().cloned().collect();
        self.loaded = updated;
        Ok(released)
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
            let source = bounded_text(&path.with_extension("lua"))?;
            let runtime = Runtime::load(id, &source, &manifest.permissions)?;
            self.disabled.remove(id);
            let replaced = self.loaded.insert(id.into(), (manifest, runtime)).is_some();
            Ok(if replaced {
                vec![id.into()]
            } else {
                Vec::new()
            })
        } else {
            self.disabled.insert(id.into());
            self.loaded.remove(id);
            Ok(vec![id.into()])
        }
    }

    pub fn enabled(&self) -> Vec<String> {
        self.loaded.keys().cloned().collect()
    }

    pub fn wants_temperature(&self) -> bool {
        self.loaded
            .values()
            .any(|(manifest, _)| manifest.events.contains(&Trigger::Temperature))
    }

    pub fn run(&mut self, trigger: Trigger, state: &Snapshot) -> RunResult {
        let mut actions = Vec::new();
        let mut disabled = Vec::new();
        self.loaded.retain(|id, (manifest, runtime)| {
            if !manifest.events.contains(&trigger) {
                return true;
            }
            match runtime.run(trigger, state) {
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
        RunResult { actions, disabled }
    }
}

fn read_manifest(path: &Path) -> Result<Manifest, PluginError> {
    let manifest: Manifest = toml::from_str(&bounded_text(path)?)?;
    if manifest.host_version != HOST_VERSION
        || !valid_id(&manifest.id)
        || path.file_stem().and_then(|stem| stem.to_str()) != Some(manifest.id.as_str())
        || manifest.events.is_empty()
        || manifest.events.len() > 16
        || manifest.permissions.len() > 3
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
