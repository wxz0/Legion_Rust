use std::{collections::BTreeMap, io::Write};

use legion_common::plugin_discovery::{LocalPlugin, LocalPlugins};
use legion_hal::backends::protected_data;
use legion_plugin::discovery::Files;
use legion_trust::{decode_sha256, sha256};
use serde::{Deserialize, Serialize};

use super::*;

const MAX_LOCAL_PLUGINS: usize = 8;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Approvals {
    allowed: bool,
    items: BTreeMap<String, Fingerprint>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Fingerprint {
    version: String,
    permissions: Vec<String>,
    files: BTreeMap<String, [u8; 32]>,
}

impl Fingerprint {
    fn digest(&self) -> Result<String, Error> {
        Ok(
            sha256(&serde_json::to_vec(self).map_err(|_| Error::Invalid)?)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        )
    }
}

struct Confirmation<'a>(&'a AtomicBool);

impl Drop for Confirmation<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Registry {
    pub fn local_status(&self) -> Result<LocalPlugins, Error> {
        let approvals = self.load_approvals()?;
        self.with_root(|root| {
            let installed = list_installed_signed(root)?;
            let stored = root.join("local");
            let Some(_directory) = optional(local::lock_path(&stored, true))? else {
                return Ok(LocalPlugins {
                    allowed: approvals.allowed,
                    items: Vec::new(),
                    installed,
                });
            };
            let mut items = Vec::new();
            for entry in fs::read_dir(stored)?.take(MAX_LOCAL_PLUGINS * 2) {
                let entry = entry?;
                let name = entry.file_name();
                let Some(id) = name.to_str().filter(|id| is_plugin_id(id)) else {
                    continue;
                };
                let settings = read_settings(root, id)?;
                if !settings.local_unsigned {
                    continue;
                }
                let approved = approvals.items.get(id);
                let mut row = LocalPlugin {
                    id: id.into(),
                    kind: settings.effective_kind().into(),
                    name: settings.name.clone(),
                    version: settings.version.clone().unwrap_or_default(),
                    enabled: false,
                    permissions: if settings.declared_permissions.is_empty()
                        && settings.effective_kind() == "game_discovery"
                    {
                        vec![PERMISSION.into()]
                    } else {
                        settings.declared_permissions.clone()
                    },
                    registry_hints: settings.declared_registry_hints.clone(),
                    well_known_roots: settings.declared_well_known_roots.clone(),
                    ui_slots: settings.ui_slots.clone(),
                    file_count: 0,
                    fingerprint: None,
                    error: None,
                };
                match inspect(&entry.path()) {
                    Ok((loaded, actual)) => {
                        row.kind = loaded.kind().into();
                        if let Some(display) = loaded.display_name() {
                            row.name = Some(display.into());
                        }
                        row.permissions = actual.permissions.clone();
                        row.registry_hints = loaded.declared_registry_summaries();
                        row.well_known_roots = loaded.declared_well_known_roots();
                        row.ui_slots = loaded.ui_slots();
                        row.file_count = actual.files.len();
                        row.fingerprint = Some(actual.digest()?);
                        if approved.is_some_and(|value| value != &actual) {
                            row.error = Some(Error::FingerprintMismatch.to_string());
                        } else {
                            row.enabled =
                                settings.enabled && approvals.allowed && approved.is_some();
                        }
                    }
                    Err(error) => row.error = Some(error.to_string()),
                }
                items.push(row);
            }
            items.sort_by(|a, b| a.id.cmp(&b.id));
            Ok(LocalPlugins {
                allowed: approvals.allowed,
                items,
                installed,
            })
        })
    }

    pub fn allow_unsigned(&self, allow: bool) -> Result<(), Error> {
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        self.changed(|| {
            let mut approvals = self.load_approvals()?;
            approvals.allowed = allow;
            if !allow {
                approvals.items.clear();
            }
            self.save_approvals(&approvals)
        })
    }

    pub fn import_unsigned(&self, from: &str) -> Result<(), Error> {
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        if !self.load_approvals()?.allowed {
            return Err(Error::ApprovalDenied);
        }
        let from = local::normalize(from).ok_or(Error::Invalid)?;
        self.update(|root| {
            let files = unsigned_files(&from)?;
            let loaded = parse_unsigned(files.clone())?;
            loaded.validate()?;
            let id = loaded.id().to_string();
            if read_settings(root, &id)?.version.is_some() {
                return Err(Error::Invalid);
            }
            let store = root.join("local");
            fs::create_dir_all(&store)?;
            let _parents = local::lock_path(&store, true)?;
            if fs::read_dir(&store)?.take(MAX_LOCAL_PLUGINS).count() >= MAX_LOCAL_PLUGINS {
                return Err(Error::Invalid);
            }
            let stage = tempfile::Builder::new()
                .prefix(".import-")
                .tempdir_in(&store)?;
            let payload = stage.path().join("payload");
            fs::create_dir(&payload)?;
            for (name, bytes) in files {
                let output = payload.join(name);
                fs::create_dir_all(output.parent().ok_or(Error::Invalid)?)?;
                fs::File::create_new(output)?.write_all(&bytes)?;
            }
            let target = store.join(&id);
            fs::rename(payload, &target)?;
            let settings = Settings {
                local_unsigned: true,
                kind: loaded.kind().into(),
                name: loaded.display_name().map(ToOwned::to_owned),
                trust_tier: Some("development".into()),
                declared_permissions: loaded.permissions(),
                declared_registry_hints: loaded.declared_registry_summaries(),
                declared_well_known_roots: loaded.declared_well_known_roots(),
                ui_slots: loaded.ui_slots(),
                providers: loaded.providers(),
                version: Some(loaded.version().into()),
                ..Settings::default()
            };
            if let Err(error) = write_settings(root, &id, settings) {
                let _ = fs::remove_dir_all(target);
                return Err(error);
            }
            Ok(())
        })
    }

    pub fn approve_unsigned(&self, id: &str, expected: &str) -> Result<(), Error> {
        if !is_plugin_id(id) || decode_sha256(expected).is_err() || !self.load_approvals()?.allowed
        {
            return Err(Error::ApprovalDenied);
        }
        if self.confirming.swap(true, Ordering::AcqRel) {
            return Err(Error::Changed);
        }
        let _confirmation = Confirmation(&self.confirming);
        let preview = self.with_root(|root| {
            let settings = read_settings(root, id)?;
            if !settings.local_unsigned {
                return Err(Error::Invalid);
            }
            let (_, actual) = inspect(&root.join("local").join(id))?;
            if actual.digest()? != expected || settings.version.as_deref() != Some(&actual.version)
            {
                return Err(Error::FingerprintMismatch);
            }
            Ok(actual)
        })?;
        if !self.mock
            && !interactive_user::confirm_unsigned_plugin(id, expected, preview.files.len())?
        {
            return Err(Error::ApprovalDenied);
        }
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        self.changed(|| {
            let mut approvals = self.load_approvals()?;
            if !approvals.allowed {
                return Err(Error::ApprovalDenied);
            }
            let settings = self.with_root(|root| {
                let mut settings = read_settings(root, id)?;
                let (loaded, actual) = inspect(&root.join("local").join(id))?;
                if !settings.local_unsigned
                    || settings.version.as_deref() != Some(&actual.version)
                    || actual != preview
                    || loaded.id() != id
                {
                    return Err(Error::FingerprintMismatch);
                }
                loaded.validate()?;
                settings.enabled = true;
                settings.kind = loaded.kind().into();
                settings.name = loaded.display_name().map(ToOwned::to_owned);
                settings.declared_permissions = actual.permissions.clone();
                settings.declared_registry_hints = loaded.declared_registry_summaries();
                settings.declared_well_known_roots = loaded.declared_well_known_roots();
                settings.ui_slots = loaded.ui_slots();
                settings.providers = loaded.providers();
                settings.approved_permissions = actual.permissions;
                settings.approved_registry_hints = loaded.declared_registry_canonical();
                settings.approved_well_known_roots = loaded.declared_well_known_roots();
                Ok(settings)
            })?;
            approvals.items.insert(id.into(), preview);
            self.save_approvals(&approvals)?;
            self.with_root(|root| write_settings(root, id, settings))
        })
    }

    pub fn revoke_unsigned(&self, id: &str, remove: bool) -> Result<(), Error> {
        if !is_plugin_id(id) {
            return Err(Error::Invalid);
        }
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        self.changed(|| {
            let mut approvals = self.load_approvals()?;
            if approvals.items.remove(id).is_some() {
                self.save_approvals(&approvals)?;
            }
            self.with_root(|root| {
                let mut settings = read_settings(root, id)?;
                if !settings.local_unsigned {
                    return Err(Error::Invalid);
                }
                if remove {
                    let store = root.join("local");
                    let _parents = optional(local::lock_path(&store, true))?;
                    match fs::remove_dir_all(store.join(id)) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error.into()),
                    }
                    crate::user_config::remove(&state_path(root, id)?)?;
                    crate::user_config::remove(&storage_path(root, id)?)?;
                } else {
                    settings.enabled = false;
                    settings.approved_permissions.clear();
                    settings.approved_registry_hints.clear();
                    settings.approved_well_known_roots.clear();
                    write_settings(root, id, settings)?;
                }
                Ok(())
            })
        })
    }

    pub(super) fn scan_approvals(&self) -> Approvals {
        self.load_approvals().unwrap_or_else(|error| {
            tracing::warn!(%error, "local plugin approval journal could not be read");
            Approvals::default()
        })
    }

    fn load_approvals(&self) -> Result<Approvals, Error> {
        let bytes = if self.mock {
            let path = self.mock_approvals_path()?;
            crate::user_config::read(&path, protected_data::APPROVAL_LIMIT)?
        } else {
            protected_data::read_approvals()?
        };
        let Some(bytes) = bytes else {
            return Ok(Approvals::default());
        };
        let approvals: Approvals = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
        if approvals.items.len() > MAX_LOCAL_PLUGINS {
            return Err(Error::Invalid);
        }
        Ok(approvals)
    }

    fn save_approvals(&self, approvals: &Approvals) -> Result<(), Error> {
        let bytes = serde_json::to_vec(approvals).map_err(|_| Error::Invalid)?;
        if approvals.items.len() > MAX_LOCAL_PLUGINS {
            return Err(Error::Invalid);
        }
        if self.mock {
            let path = self.mock_approvals_path()?;
            crate::user_config::save(&path, protected_data::APPROVAL_LIMIT, &bytes)?;
        } else {
            protected_data::write_approvals(&bytes)?;
        }
        Ok(())
    }

    fn mock_approvals_path(&self) -> Result<PathBuf, Error> {
        if let Some(root) = &self.isolated {
            Ok(root.join("mock-approved-local.json"))
        } else {
            Ok(app_data::product_data()?
                .join("plugins.mock")
                .join("mock-approved-local.json"))
        }
    }
}

fn unsigned_files(path: &Path) -> Result<Files, Error> {
    let files = local::read_package(path)?;
    if files.metadata.is_some()
        || files.signature.is_some()
        || files
            .contents
            .values()
            .any(|file| std::str::from_utf8(file).is_err() || file.contains(&0))
    {
        return Err(Error::Invalid);
    }
    Ok(files.contents)
}

fn parse_unsigned(files: Files) -> Result<LoadedPackage, Error> {
    let package = PluginPackage::from_files(&files, None)?;
    Ok(LoadedPackage {
        package,
        trust_tier: Some("development".into()),
    })
}

fn inspect(path: &Path) -> Result<(LoadedPackage, Fingerprint), Error> {
    let files = unsigned_files(path)?;
    let fingerprints = files
        .iter()
        .map(|(name, bytes)| (name.clone(), sha256(bytes)))
        .collect();
    let loaded = parse_unsigned(files)?;
    let fingerprint = Fingerprint {
        version: loaded.version().into(),
        permissions: loaded.permissions(),
        files: fingerprints,
    };
    Ok((loaded, fingerprint))
}

pub(super) fn read_approved_package(
    root: &Path,
    id: &str,
    version: &str,
    approvals: &Approvals,
) -> Result<(LoadedPackage, String), Error> {
    let Some(approved) = approvals.items.get(id).filter(|_| approvals.allowed) else {
        return Err(Error::ApprovalDenied);
    };
    let (loaded, actual) =
        inspect(&root.join("local").join(id)).map_err(|_| Error::FingerprintMismatch)?;
    if &actual != approved || actual.version != version || loaded.id() != id {
        return Err(Error::FingerprintMismatch);
    }
    let digest = actual.digest()?;
    Ok((loaded, format!("local:{digest}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_survives_restart_and_refuses_changed_or_added_files() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let source = temp.path().join("source");
        let installed = temp.path().join("profile");
        let library = temp.path().join("games");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&library).unwrap();
        fs::create_dir(library.join("Tools")).unwrap();
        fs::write(library.join("TestGame.exe"), []).unwrap();
        fs::write(
            source.join("manifest.toml"),
            r#"
id = "local-test"
version = "1.0.0"
host_version = 3
kind = "game_discovery"
trust_tier = "development"
permissions = ["game_discovery_read"]

[[providers]]
id = "custom_dir"
label = "自选目录"
"#,
        )
        .unwrap();
        let script = r#"return function()
    for _, root in ipairs(legion.roots()) do
        assert(legion.exclude(root .. "/Tools"))
        for _, name in ipairs(legion.list_files(root)) do
            legion.candidate(root .. "/" .. name, "Demo")
        end
    end
end"#;
        fs::write(source.join("plugin.lua"), script).unwrap();
        let registry = Registry::new(true, Some(installed.clone()));
        let path = source.to_str().unwrap();
        assert!(matches!(
            registry.import_unsigned(path),
            Err(Error::ApprovalDenied)
        ));
        registry.allow_unsigned(true).unwrap();
        registry.import_unsigned(path).unwrap();
        let status = registry.local_status().unwrap();
        assert!(!status.items[0].enabled);
        assert!(registry.scan(false).unwrap().candidates.is_empty());
        let digest = status.items[0].fingerprint.as_deref().unwrap();
        assert!(matches!(
            registry.approve_unsigned("local-test", &"00".repeat(32)),
            Err(Error::FingerprintMismatch)
        ));
        registry.approve_unsigned("local-test", digest).unwrap();
        let registry = Registry::new(true, Some(installed.clone()));
        assert!(registry.local_status().unwrap().items[0].enabled);
        registry
            .approve_user_directory("local-test", library.to_str().unwrap())
            .unwrap();
        let scan = registry.scan(false).unwrap();
        assert_eq!(scan.candidates.len(), 1, "{scan:?}");
        let tools = local::normalize(&display_path(&library.join("Tools"))).unwrap();
        assert_eq!(scan.excluded_paths, [display_path(&tools)]);
        let local = installed.join("plugins/local/local-test");
        fs::write(local.join("plugin.lua"), format!("{script}\n-- changed")).unwrap();
        let scan = registry.scan(false).unwrap();
        assert!(scan.candidates.is_empty());
        assert!(scan.errors[0].message.contains("fingerprint"));
        fs::write(local.join("plugin.lua"), script).unwrap();
        fs::write(local.join("extra.lua"), "return true").unwrap();
        assert!(registry.scan(false).unwrap().candidates.is_empty());
        registry.revoke_unsigned("local-test", true).unwrap();
        assert!(registry.local_status().unwrap().items.is_empty());
        assert!(registry.load_approvals().unwrap().items.is_empty());
    }

    #[test]
    fn local_event_plugin_imports_approves_and_exposes_active_runtime_package() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let source = temp.path().join("quick-source");
        let installed = temp.path().join("profile");
        fs::create_dir(&source).unwrap();
        fs::write(
            source.join("manifest.toml"),
            r#"
id = "quick-local"
version = "1.0.0"
host_version = 3
kind = "event"
title = "快捷本地扩展"
trust_tier = "development"
ui_slots = ["sidebar", "dashboard"]
permissions = ["read_state", "set_performance"]
"#,
        )
        .unwrap();
        fs::write(
            source.join("plugin.lua"),
            r#"return {
    render_ui = function()
        return { id = "main", slot = "sidebar", title = "快捷本地扩展", controls = {} }
    end,
}"#,
        )
        .unwrap();

        let registry = Registry::new(true, Some(installed));
        registry.allow_unsigned(true).unwrap();
        registry.import_unsigned(source.to_str().unwrap()).unwrap();
        let status = registry.local_status().unwrap();
        assert_eq!(status.items.len(), 1);
        assert_eq!(status.items[0].kind, "event");
        assert_eq!(status.items[0].name.as_deref(), Some("快捷本地扩展"));
        assert!(!status.items[0].enabled);
        assert!(registry.active_event_plugins().unwrap().is_empty());

        let digest = status.items[0].fingerprint.as_deref().unwrap();
        registry.approve_unsigned("quick-local", digest).unwrap();
        let active = registry.active_event_plugins().unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].package.manifest.id, "quick-local");

        registry.revoke_unsigned("quick-local", false).unwrap();
        assert!(registry.active_event_plugins().unwrap().is_empty());

        registry.revoke_unsigned("quick-local", true).unwrap();
        assert!(registry.local_status().unwrap().items.is_empty());
    }
}
