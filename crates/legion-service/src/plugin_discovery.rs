use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use legion_common::{
    game_scheduler::{DiscoveredGame, GameSource},
    plugin_discovery::{
        Candidate, InstalledPlugin, LocalPlugins, PendingPath, PluginBatchInstallItem,
        PluginBatchInstallResult, PluginVersionRef, ProviderSpec, RegistryHint, RegistryHive,
        RegistrySubkey, RegistryWow64, ScanResult, Settings, SourceError,
    },
};
use legion_hal::backends::{
    app_data, exe_inspect::DrivePolicy, game_store, interactive_user, plugin_registry,
};
use legion_plugin::{
    ExternalPlugin, PluginPackage,
    discovery::{Host, local},
    storage::{MAX_STORAGE_BYTES, PluginStorage},
};
use legion_trust::{Version, is_plugin_id, is_reparse_point, require_newer, verify_package};
use tokio::sync::Notify;

mod classify;
mod unsigned;

use classify::{Decision, classify_executable, collect_candidate};
pub use classify::{classify_cached_windows_games, classify_windows_games};
use unsigned::Approvals;

const STATE_LIMIT: u64 = 64 * 1024;
const MAX_PLUGINS: usize = 64;
const MAX_BATCH_ERROR_BYTES: usize = 192;
const MAX_ROOTS: usize = 24;
const MAX_PROVIDER_EXCLUSIONS: usize = 96;
const MAX_SCAN_EXCLUSIONS: usize = 1024;
const PERMISSION: &str = "game_discovery_read";
const USER_PICKED_PROVIDER_KEY: &str = "*";

/// Host-wide allowlist of read-only plain-text manifest/config extensions that discovery
/// plugins may declare via `provider.file_extensions`. Binary/executable/secret formats
/// are never permitted.
const ALLOWED_TEXT_EXTENSIONS: &[&str] = &[
    "acf", "cfg", "ini", "item", "json", "manifest", "toml", "txt", "vdf", "xml", "yaml", "yml",
];

pub struct Registry {
    isolated: Option<PathBuf>,
    mock: bool,
    access: Mutex<()>,
    generation: AtomicU64,
    discovery_changed: Notify,
    confirming: AtomicBool,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Trust(#[from] legion_trust::TrustError),
    #[error(transparent)]
    Plugin(#[from] legion_plugin::PluginError),
    #[error("invalid plugin settings or identity")]
    Invalid,
    #[error("plugin settings changed in another client")]
    Changed,
    #[error("local plugin fingerprint differs from the approved files")]
    FingerprintMismatch,
    #[error("local unsigned plugins are disabled or the authorization was declined")]
    ApprovalDenied,
}

impl Registry {
    pub fn new(mock: bool, isolated: Option<PathBuf>) -> Self {
        Self {
            isolated,
            mock,
            access: Mutex::new(()),
            generation: AtomicU64::new(0),
            discovery_changed: Notify::new(),
            confirming: AtomicBool::new(false),
        }
    }

    pub fn settings(&self, id: &str) -> Result<Settings, Error> {
        self.with_root(|root| read_settings(root, id))
    }

    pub fn save_storage(&self, id: &str, storage: &PluginStorage) -> Result<(), Error> {
        if !is_plugin_id(id) {
            return Err(Error::Invalid);
        }
        let bytes = storage.to_json_bytes().map_err(|_| Error::Invalid)?;
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        self.update(|root| {
            let path = storage_path(root, id)?;
            crate::user_config::save(&path, MAX_STORAGE_BYTES as u64, &bytes)?;
            Ok(())
        })
    }

    /// Grants read-only root access to a directory explicitly picked by the user via a
    /// declarative `directory_list` control for a plugin holding `game_discovery_read`.
    pub fn approve_user_directory(&self, id: &str, path: &str) -> Result<(), Error> {
        if !is_plugin_id(id) {
            return Err(Error::Invalid);
        }
        let normalized = display_path(&local::normalize(path).ok_or(Error::Invalid)?);
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        self.update(|root| {
            let mut settings = read_settings(root, id)?;
            if !settings.enabled
                || !settings
                    .approved_permissions
                    .iter()
                    .any(|p| p == PERMISSION)
            {
                return Ok(());
            }
            let entry = settings
                .approved_roots
                .entry(USER_PICKED_PROVIDER_KEY.into())
                .or_default();
            if entry.len() < MAX_ROOTS
                && !entry
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&normalized))
            {
                entry.push(normalized);
                write_settings(root, id, settings)?;
            }
            Ok(())
        })
    }

    pub fn audit(&self) -> Result<(), Error> {
        let approvals = self.scan_approvals();
        self.with_root(|root| {
            let directory = root.join("settings");
            let Some(_guard) = optional(local::lock_path(&directory, true))? else {
                return Ok(());
            };
            for entry in fs::read_dir(directory)?.take(MAX_PLUGINS) {
                let entry = entry?;
                let name = entry.file_name();
                if let Some(id) = name.to_str().and_then(|item| item.strip_suffix(".toml"))
                    && is_plugin_id(id)
                {
                    let inspected = read_settings(root, id).and_then(|settings| {
                        if let Some(version) = &settings.version {
                            if settings.local_unsigned && !settings.enabled {
                                return Ok(());
                            }
                            read_selected_package(root, id, version, &settings, &approvals)?;
                        }
                        Ok(())
                    });
                    if let Err(error) = inspected {
                        tracing::warn!(plugin = id, %error, "installed plugin verification failed");
                    }
                }
            }
            Ok(())
        })
    }

    pub fn register(&self, id: &str, version: &str) -> Result<(), Error> {
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        self.update(|root| {
            let loaded = read_verified_package(root, id, version)?;
            register_verified(root, &loaded, false, false).map(|_| ())
        })
    }

    pub fn register_batch(
        &self,
        items: &[PluginVersionRef],
    ) -> Result<PluginBatchInstallResult, Error> {
        self.register_batch_with(items, read_verified_package)
    }

    fn register_batch_with(
        &self,
        items: &[PluginVersionRef],
        read_package: impl Fn(&Path, &str, &str) -> Result<LoadedPackage, Error>,
    ) -> Result<PluginBatchInstallResult, Error> {
        if items.is_empty()
            || items.len() > MAX_PLUGINS
            || items
                .iter()
                .map(|item| &item.id)
                .collect::<BTreeSet<_>>()
                .len()
                != items.len()
        {
            return Err(Error::Invalid);
        }
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        self.changed(|| {
            let items = self.with_root(|root| {
                let mut results = Vec::with_capacity(items.len());
                for item in items {
                    let result = read_package(root, &item.id, &item.version).and_then(|loaded| {
                        register_verified(root, &loaded, item.approve_scope, true)
                    });
                    let (requires_reapproval, error) = match result {
                        Ok(requires_reapproval) => (requires_reapproval, None),
                        Err(error) => {
                            let mut message = error.to_string();
                            message.truncate(message.floor_char_boundary(MAX_BATCH_ERROR_BYTES));
                            (false, Some(message))
                        }
                    };
                    results.push(PluginBatchInstallItem {
                        id: item.id.clone(),
                        version: item.version.clone(),
                        ok: error.is_none(),
                        requires_reapproval,
                        error,
                    });
                }
                Ok(results)
            })?;
            Ok(PluginBatchInstallResult {
                items,
                local: self.local_status()?,
            })
        })
    }

    pub fn rollback(&self, id: &str, version: &str) -> Result<LocalPlugins, Error> {
        self.rollback_with(id, version, read_verified_package)
    }

    fn rollback_with(
        &self,
        id: &str,
        version: &str,
        read_package: impl FnOnce(&Path, &str, &str) -> Result<LoadedPackage, Error>,
    ) -> Result<LocalPlugins, Error> {
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        self.changed(|| {
            self.with_root(|root| {
                let mut settings = read_settings(root, id)?;
                if settings.local_unsigned || settings.previous_version.as_deref() != Some(version)
                {
                    return Err(Error::Invalid);
                }
                require_newer(settings.version.as_deref().ok_or(Error::Invalid)?, version)?;
                let loaded = read_package(root, id, version)?;
                let permissions = loaded.permissions();
                let within_scope = permissions
                    .iter()
                    .all(|permission| settings.approved_permissions.contains(permission))
                    && settings.effective_kind() == loaded.kind()
                    && loaded
                        .ui_slots()
                        .iter()
                        .all(|slot| settings.ui_slots.contains(slot))
                    && known_providers(&settings, &loaded)
                    && approval_resources_cover(&settings, &loaded);
                if within_scope && settings.enabled {
                    approve_package(&mut settings, &loaded);
                } else {
                    disable_package(&mut settings);
                }
                settings.previous_version = None;
                update_package_settings(&mut settings, &loaded);
                write_settings(root, id, settings)
            })?;
            self.local_status()
        })
    }

    pub fn prune_old_versions(&self, ids: &[String]) -> Result<usize, Error> {
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        self.with_root(|root| {
            let mut removed = 0;
            for id in ids.iter().filter(|id| is_plugin_id(id)) {
                if let Err(error) = prune_plugin_versions(root, id, &mut removed) {
                    tracing::warn!(plugin = id, %error, "could not inspect old plugin versions");
                }
            }
            Ok(removed)
        })
    }

    pub fn set_installed_enabled(&self, id: &str, enabled: bool) -> Result<(), Error> {
        if !is_plugin_id(id) {
            return Err(Error::Invalid);
        }
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        self.update(|root| {
            let mut settings = read_settings(root, id)?;
            if settings.local_unsigned {
                return Err(Error::Invalid);
            }
            let version = settings.version.as_deref().ok_or(Error::Invalid)?;
            if enabled {
                let loaded = read_verified_package(root, id, version)?;
                update_package_settings(&mut settings, &loaded);
                approve_package(&mut settings, &loaded);
            } else {
                disable_package(&mut settings);
            }
            write_settings(root, id, settings)
        })
    }

    pub fn active_event_plugins(&self) -> Result<Vec<ExternalPlugin>, Error> {
        self.verified_active_plugins().map(|(runtime, _)| runtime)
    }

    pub fn verified_active_plugins(&self) -> Result<(Vec<ExternalPlugin>, Vec<String>), Error> {
        let approvals = self.scan_approvals();
        self.with_root(|root| {
            let directory = root.join("settings");
            let Some(_guard) = optional(local::lock_path(&directory, true))? else {
                return Ok((Vec::new(), Vec::new()));
            };
            let mut active = Vec::new();
            let mut without_runtime = Vec::new();
            for entry in fs::read_dir(directory)?.take(MAX_PLUGINS) {
                let entry = entry?;
                let name = entry.file_name();
                let Some(id) = name
                    .to_str()
                    .and_then(|item| item.strip_suffix(".toml"))
                    .filter(|id| is_plugin_id(id))
                else {
                    continue;
                };
                let Ok(settings) = read_settings(root, id) else {
                    continue;
                };
                if !settings.enabled {
                    continue;
                }
                let Some(version) = settings.version.as_deref() else {
                    continue;
                };
                match read_selected_package(root, id, version, &settings, &approvals) {
                    Ok((loaded, revision_key)) if settings.approved_permissions == loaded.permissions() => {
                        if loaded.package.has_runtime() {
                            let storage = read_storage(root, id);
                            active.push(loaded.package.into_external(revision_key, storage));
                        } else if !settings.local_unsigned {
                            without_runtime.push(id.into());
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(plugin = id, %error, "packaged plugin skipped during UI/event sync");
                    }
                }
            }
            active.sort_by(|a, b| a.package.manifest.id.cmp(&b.package.manifest.id));
            Ok((active, without_runtime))
        })
    }

    pub fn uninstall(&self, id: &str) -> Result<(), Error> {
        if !is_plugin_id(id) {
            return Err(Error::Invalid);
        }
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        self.update(|root| {
            let settings = read_settings(root, id)?;
            if settings.local_unsigned {
                return Err(Error::Invalid);
            }
            let installed = root.join("installed");
            let _parents = optional(local::lock_path(&installed, true))?;
            match fs::remove_dir_all(installed.join(id)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            crate::user_config::remove(&state_path(root, id)?)?;
            crate::user_config::remove(&storage_path(root, id)?)?;
            Ok(())
        })
    }

    pub fn replace(&self, id: &str, revision: u32, mut settings: Settings) -> Result<(), Error> {
        let _guard = self.access.lock().map_err(|_| Error::Invalid)?;
        let approvals = self.scan_approvals();
        self.update(|root| {
            let current = read_settings(root, id)?;
            if revision != current.revision {
                return Err(Error::Changed);
            }
            let version = current.version.as_deref().ok_or(Error::Invalid)?;
            if settings.version != current.version
                || settings.local_unsigned != current.local_unsigned
            {
                return Err(Error::Invalid);
            }
            if settings.enabled || !current.local_unsigned {
                let (loaded, _) = read_selected_package(root, id, version, &current, &approvals)?;
                if settings.enabled && settings.approved_permissions != loaded.permissions() {
                    return Err(Error::Invalid);
                }
                // Keep authoritative manifest declarations owned by the host.
                settings.kind = loaded.kind().into();
                settings.name = loaded.display_name().map(ToOwned::to_owned);
                settings.trust_tier = loaded.trust_tier().map(ToOwned::to_owned);
                settings.declared_permissions = loaded.permissions();
                settings.ui_slots = loaded.ui_slots();
                settings.providers = loaded.providers();
                settings.declared_registry_hints = loaded.declared_registry_summaries();
                settings.declared_well_known_roots = loaded.declared_well_known_roots();
                settings.approved_registry_hints = current.approved_registry_hints.clone();
                settings.approved_well_known_roots = current.approved_well_known_roots.clone();
            }
            for paths in settings
                .approved_roots
                .values_mut()
                .chain(settings.rejected_roots.values_mut())
            {
                if paths.len() > MAX_ROOTS {
                    return Err(Error::Invalid);
                }
                for path in paths {
                    *path = display_path(&local::normalize(path).ok_or(Error::Invalid)?);
                }
            }
            if !settings.enabled {
                settings.approved_permissions.clear();
                settings.approved_registry_hints.clear();
                settings.approved_well_known_roots.clear();
            }
            settings.revision = current.revision;
            // The previous version is registry-owned, including when a v1 client omits it.
            settings.previous_version = current.previous_version;
            write_settings(root, id, settings)
        })?;
        Ok(())
    }

    pub fn scan(&self, only_default_enabled: bool) -> Result<ScanResult, Error> {
        let generation = self.generation();
        if !generation.is_multiple_of(2) {
            return Ok(ScanResult::default());
        }
        let approvals = self.scan_approvals();
        let scan = self
            .with_root(|root| self.scan_root(root, only_default_enabled, generation, &approvals))?;
        if self.generation.load(Ordering::Acquire) != generation {
            return Ok(ScanResult::default());
        }
        Ok(scan)
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub async fn wait_for_discovery_change(&self) {
        self.discovery_changed.notified().await;
    }

    fn scan_root(
        &self,
        root: &Path,
        only_default_enabled: bool,
        generation: u64,
        approvals: &Approvals,
    ) -> Result<ScanResult, Error> {
        let directory = root.join("settings");
        let Some(_guard) = optional(local::lock_path(&directory, true))? else {
            return Ok(ScanResult::default());
        };
        let mut result = ScanResult::default();
        let mut exclusions = BTreeSet::new();
        for entry in fs::read_dir(directory)?.take(MAX_PLUGINS) {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|name| name.strip_suffix(".toml"))
                .filter(|id| is_plugin_id(id))
            else {
                continue;
            };
            let settings = match read_settings(root, id) {
                Ok(settings)
                    if settings.enabled
                        && settings
                            .approved_permissions
                            .iter()
                            .any(|perm| perm == PERMISSION) =>
                {
                    settings
                }
                _ => continue,
            };
            let Some(version) = &settings.version else {
                continue;
            };
            let loaded =
                read_selected_package(root, id, version, &settings, approvals).map(|(pkg, _)| pkg);
            if let Err(error) = &loaded {
                tracing::warn!(plugin = id, %error, "plugin skipped during game discovery");
            }
            let providers: Vec<ProviderSpec> = match &loaded {
                Ok(pkg) => pkg.providers(),
                Err(_) => settings.providers.clone(),
            };
            if providers.is_empty() {
                continue;
            }
            let storage = read_storage(root, id);
            for provider_spec in providers {
                if self.generation.load(Ordering::Acquire) != generation {
                    break;
                }
                if only_default_enabled && !provider_spec.default_enabled {
                    continue;
                }
                let provider_id = provider_spec.id.clone();
                let provider_label = provider_spec.label.clone();
                let result_for_source =
                    loaded
                        .as_ref()
                        .map_err(ToString::to_string)
                        .and_then(|pkg| {
                            if settings.approved_permissions != pkg.permissions() {
                                return Err("plugin permissions require re-approval".into());
                            }
                            let mut host = Scanner::new(
                                id,
                                provider_spec,
                                &settings,
                                storage.clone(),
                                self.mock,
                                &self.generation,
                                generation,
                            )
                            .map_err(|error| error.to_string())?;
                            pkg.package
                                .run_discovery(&provider_id, &mut host)
                                .map_err(|error| error.to_string())?;
                            host.budget().map_err(|error| error.to_string())?;
                            Ok(host.result)
                        });
                match result_for_source {
                    Ok(scan) => {
                        result.candidates.extend(scan.candidates);
                        result.review.extend(scan.review);
                        result.pending_paths.extend(scan.pending_paths);
                        result.errors.extend(scan.errors);
                        result.truncated |= scan.truncated;
                        for path in scan.excluded_paths {
                            if exclusions.contains(&path) {
                                continue;
                            }
                            if exclusions.len() >= MAX_SCAN_EXCLUSIONS {
                                result.truncated = true;
                                break;
                            }
                            exclusions.insert(path);
                        }
                    }
                    Err(message) => result.errors.push(SourceError {
                        plugin_id: id.into(),
                        provider_id,
                        provider_label,
                        message: message.chars().take(256).collect(),
                    }),
                }
            }
        }
        result.excluded_paths = exclusions.into_iter().collect();
        Ok(result)
    }

    fn update(&self, action: impl FnOnce(&Path) -> Result<(), Error>) -> Result<(), Error> {
        self.changed(|| self.with_root(action))
    }

    fn changed<T>(&self, action: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
        self.generation.fetch_add(1, Ordering::AcqRel);
        let result = action();
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.discovery_changed.notify_one();
        result
    }

    fn with_root<T>(&self, action: impl FnOnce(&Path) -> Result<T, Error>) -> Result<T, Error> {
        if self.mock
            && let Some(dir) = &self.isolated
        {
            return action(&dir.join("plugins"));
        }
        interactive_user::as_user(|| {
            let root = match (&self.isolated, self.mock) {
                (Some(path), _) => path.join("plugins"),
                (None, true) => app_data::product_data()?.join("plugins.mock"),
                (None, false) => app_data::product_data()?.join("plugins"),
            };
            action(&root)
        })?
    }
}

pub(super) struct LoadedPackage {
    pub(super) package: PluginPackage,
    pub(super) trust_tier: Option<String>,
}

impl LoadedPackage {
    pub(super) fn kind(&self) -> &str {
        self.package.manifest.kind.as_str()
    }

    pub(super) fn id(&self) -> &str {
        self.package.manifest.id.as_str()
    }

    pub(super) fn version(&self) -> &str {
        self.package.manifest.version.as_str()
    }

    pub(super) fn display_name(&self) -> Option<&str> {
        self.package.manifest.display_name()
    }

    pub(super) fn trust_tier(&self) -> Option<&str> {
        self.trust_tier.as_deref()
    }

    pub(super) fn permissions(&self) -> Vec<String> {
        self.package.manifest.permission_names()
    }

    pub(super) fn ui_slots(&self) -> Vec<String> {
        self.package.manifest.slot_names()
    }

    pub(super) fn providers(&self) -> Vec<ProviderSpec> {
        self.package.manifest.providers.clone()
    }

    pub(super) fn declared_registry_summaries(&self) -> Vec<String> {
        self.package.manifest.declared_registry_summaries()
    }

    pub(super) fn declared_registry_canonical(&self) -> Vec<String> {
        self.package.manifest.declared_registry_canonical()
    }

    pub(super) fn declared_well_known_roots(&self) -> Vec<String> {
        self.package.manifest.declared_well_known_roots()
    }

    pub(super) fn validate(&self) -> Result<(), Error> {
        Ok(self.package.validate()?)
    }
}

fn read_selected_package(
    root: &Path,
    id: &str,
    version: &str,
    settings: &Settings,
    approvals: &Approvals,
) -> Result<(LoadedPackage, String), Error> {
    if settings.local_unsigned {
        return unsigned::read_approved_package(root, id, version, approvals);
    }
    let package = read_verified_package(root, id, version)?;
    Ok((package, format!("signed:{version}")))
}

fn read_verified_package(root: &Path, id: &str, version: &str) -> Result<LoadedPackage, Error> {
    if !is_plugin_id(id) || Version::parse(version).is_err() {
        return Err(Error::Invalid);
    }
    let files = local::read_package(&root.join("installed").join(id).join(version))?;
    let verified = verify_package(
        files.metadata.as_deref().ok_or(Error::Invalid)?,
        files.signature.as_deref().ok_or(Error::Invalid)?,
        files.contents,
    )?;
    if verified.manifest().id != id || verified.manifest().version != version {
        return Err(Error::Invalid);
    }
    let trust_tier = Some(verified.manifest().trust_tier.clone());
    let package = PluginPackage::from_verified(verified)?;
    Ok(LoadedPackage {
        package,
        trust_tier,
    })
}

fn register_verified(
    root: &Path,
    loaded: &LoadedPackage,
    approve_scope: bool,
    allow_current: bool,
) -> Result<bool, Error> {
    let id = loaded.id();
    let version = loaded.version();
    let mut settings = read_settings(root, id)?;
    if settings.local_unsigned {
        return Err(Error::Invalid);
    }
    let permissions = loaded.permissions();
    let same_version = settings.version.as_deref() == Some(version);
    if same_version && allow_current {
        // A retried install must not change a current version's enablement or backup.
        return Ok(!settings.enabled
            && (settings.approved_permissions != permissions
                || !approval_resources_cover(&settings, loaded)));
    }
    if let Some(current) = &settings.version {
        require_newer(version, current)?;
    }
    let scope_changed = settings.effective_kind() != loaded.kind()
        || settings.ui_slots != loaded.ui_slots()
        || !known_providers(&settings, loaded)
        || if settings.enabled {
            settings.approved_permissions != permissions
                || !approval_resources_cover(&settings, loaded)
        } else {
            settings.declared_permissions != permissions
                || !loaded
                    .declared_registry_summaries()
                    .iter()
                    .all(|hint| settings.declared_registry_hints.contains(hint))
                || !roots_cover(&settings.declared_well_known_roots, loaded)
        };
    if scope_changed {
        if approve_scope {
            approve_package(&mut settings, loaded);
        } else {
            disable_package(&mut settings);
        }
    }
    settings.previous_version = settings.version.take();
    update_package_settings(&mut settings, loaded);
    write_settings(root, id, settings)?;
    Ok(scope_changed && !approve_scope)
}

fn known_providers(settings: &Settings, loaded: &LoadedPackage) -> bool {
    loaded.package.manifest.providers.iter().all(|provider| {
        settings.providers.iter().any(|known| {
            known.id == provider.id
                && provider
                    .file_extensions
                    .iter()
                    .all(|extension| known.file_extensions.contains(extension))
        })
    })
}

fn roots_cover(approved: &[String], loaded: &LoadedPackage) -> bool {
    loaded.declared_well_known_roots().iter().all(|root| {
        approved
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(root))
    })
}

fn approval_resources_cover(settings: &Settings, loaded: &LoadedPackage) -> bool {
    loaded
        .declared_registry_canonical()
        .iter()
        .all(|hint| settings.approved_registry_hints.contains(hint))
        && roots_cover(&settings.approved_well_known_roots, loaded)
}

fn approve_package(settings: &mut Settings, loaded: &LoadedPackage) {
    settings.enabled = true;
    settings.approved_permissions = loaded.permissions();
    settings.approved_registry_hints = loaded.declared_registry_canonical();
    settings.approved_well_known_roots = loaded.declared_well_known_roots();
}

fn disable_package(settings: &mut Settings) {
    settings.enabled = false;
    settings.approved_permissions.clear();
    settings.approved_registry_hints.clear();
    settings.approved_well_known_roots.clear();
}

fn update_package_settings(settings: &mut Settings, loaded: &LoadedPackage) {
    settings.version = Some(loaded.version().into());
    settings.kind = loaded.kind().into();
    settings.name = loaded.display_name().map(ToOwned::to_owned);
    settings.trust_tier = loaded.trust_tier().map(ToOwned::to_owned);
    settings.declared_permissions = loaded.permissions();
    settings.declared_registry_hints = loaded.declared_registry_summaries();
    settings.declared_well_known_roots = loaded.declared_well_known_roots();
    settings.ui_slots = loaded.ui_slots();
    settings.providers = loaded.providers();
}

fn prune_plugin_versions(root: &Path, id: &str, removed: &mut usize) -> Result<(), Error> {
    let settings = read_settings(root, id)?;
    let Some(active_name) = settings
        .version
        .as_deref()
        .filter(|_| !settings.local_unsigned)
    else {
        return Ok(());
    };
    let active = Version::parse(active_name).map_err(legion_trust::TrustError::from)?;
    let directory = root.join("installed").join(id);
    let Some(_parents) = optional(local::lock_path(&directory.join(active_name), true))? else {
        return Ok(());
    };
    for entry in fs::read_dir(directory)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!(plugin = id, %error, "could not inspect plugin version directory");
                continue;
            }
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with("install-")
            || name.eq_ignore_ascii_case(active_name)
            || settings
                .previous_version
                .as_deref()
                .is_some_and(|previous| name.eq_ignore_ascii_case(previous))
            || !Version::parse(name).is_ok_and(|version| version.cmp_precedence(&active).is_lt())
        {
            continue;
        }
        let path = entry.path();
        let result = path.symlink_metadata().and_then(|metadata| {
            if metadata.is_dir() && !is_reparse_point(&metadata) {
                fs::remove_dir_all(&path)?;
                *removed += 1;
            }
            Ok(())
        });
        if let Err(error) = result {
            tracing::warn!(plugin = id, %error, "could not prune old plugin version");
        }
    }
    Ok(())
}

fn list_installed_signed(root: &Path) -> Result<Vec<InstalledPlugin>, Error> {
    let directory = root.join("settings");
    let Some(_guard) = optional(local::lock_path(&directory, true))? else {
        return Ok(Vec::new());
    };
    let mut installed = Vec::new();
    for entry in fs::read_dir(directory)?.take(MAX_PLUGINS * 2) {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|item| item.strip_suffix(".toml"))
            .filter(|id| is_plugin_id(id))
        else {
            continue;
        };
        let Ok(settings) = read_settings(root, id) else {
            continue;
        };
        if settings.local_unsigned {
            continue;
        }
        let Some(version) = settings.version.clone() else {
            continue;
        };
        let mut row = InstalledPlugin {
            id: id.into(),
            kind: settings.effective_kind().into(),
            name: settings.name.clone(),
            version: version.clone(),
            previous_version: settings
                .previous_version
                .as_ref()
                .filter(|previous| {
                    require_newer(&version, previous).is_ok()
                        && local::lock_path(&root.join("installed").join(id).join(previous), true)
                            .is_ok()
                })
                .cloned(),
            trust_tier: settings
                .trust_tier
                .clone()
                .unwrap_or_else(|| "official".into()),
            permissions: if settings.declared_permissions.is_empty()
                && settings.effective_kind() == "game_discovery"
            {
                vec![PERMISSION.into()]
            } else {
                settings.declared_permissions.clone()
            },
            registry_hints: settings.declared_registry_hints.clone(),
            well_known_roots: settings.declared_well_known_roots.clone(),
            ui_slots: if settings.ui_slots.is_empty()
                && settings.effective_kind() == "game_discovery"
            {
                vec!["game_scheduler.discovery".into()]
            } else {
                settings.ui_slots.clone()
            },
            enabled: settings.enabled,
            error: None,
        };
        match read_verified_package(root, id, &version) {
            Ok(loaded) => {
                row.kind = loaded.kind().into();
                if let Some(display) = loaded.display_name() {
                    row.name = Some(display.into());
                }
                if let Some(tier) = loaded.trust_tier() {
                    row.trust_tier = tier.into();
                }
                row.permissions = loaded.permissions();
                row.registry_hints = loaded.declared_registry_summaries();
                row.well_known_roots = loaded.declared_well_known_roots();
                row.ui_slots = loaded.ui_slots();
            }
            Err(error) => {
                row.enabled = false;
                row.error = Some(error.to_string());
            }
        }
        installed.push(row);
    }
    installed.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(installed)
}

fn state_path(root: &Path, id: &str) -> Result<PathBuf, Error> {
    if !is_plugin_id(id) {
        return Err(Error::Invalid);
    }
    Ok(root.join("settings").join(format!("{id}.toml")))
}

fn storage_path(root: &Path, id: &str) -> Result<PathBuf, Error> {
    if !is_plugin_id(id) {
        return Err(Error::Invalid);
    }
    Ok(root.join("storage").join(format!("{id}.json")))
}

fn read_storage(root: &Path, id: &str) -> PluginStorage {
    let Ok(path) = storage_path(root, id) else {
        return PluginStorage::default();
    };
    let Ok(Some(bytes)) = optional(local::read(&path, MAX_STORAGE_BYTES)) else {
        return PluginStorage::default();
    };
    PluginStorage::from_json_bytes(&bytes).unwrap_or_else(|error| {
        tracing::warn!(plugin = id, %error, "ignoring corrupted plugin storage");
        PluginStorage::default()
    })
}

fn read_settings(root: &Path, id: &str) -> Result<Settings, Error> {
    let path = state_path(root, id)?;
    let Some(bytes) = optional(local::read(&path, STATE_LIMIT as usize))? else {
        return Ok(Settings::default());
    };
    toml::from_str(std::str::from_utf8(&bytes).map_err(|_| Error::Invalid)?)
        .map_err(|_| Error::Invalid)
}

fn write_settings(root: &Path, id: &str, mut settings: Settings) -> Result<(), Error> {
    let path = state_path(root, id)?;
    settings.revision = settings.revision.checked_add(1).ok_or(Error::Invalid)?;
    let bytes = toml::to_string(&settings).map_err(|_| Error::Invalid)?;
    crate::user_config::save(&path, STATE_LIMIT, bytes.as_bytes())?;
    Ok(())
}

fn optional<T>(value: io::Result<T>) -> io::Result<Option<T>> {
    match value {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn expand_well_known_root(template: &str) -> io::Result<Option<PathBuf>> {
    let trimmed = template.trim().replace('/', "\\");
    if trimmed.is_empty() || trimmed.contains("..") {
        return Ok(None);
    }
    let lowered = trimmed.to_ascii_lowercase();
    type FolderResolver = fn() -> io::Result<PathBuf>;
    let prefixes: [(&str, FolderResolver); 4] = [
        ("%programdata%", app_data::program_data),
        ("%localappdata%", app_data::local_app_data),
        ("%appdata%", app_data::roaming_app_data),
        ("%public%", app_data::public_data),
    ];
    for (prefix, resolver) in prefixes {
        if let Some(rest) = lowered.strip_prefix(prefix) {
            if !rest.is_empty() && !rest.starts_with('\\') {
                return Ok(None);
            }
            let suffix = trimmed[prefix.len()..].trim_start_matches('\\');
            let base = resolver()?;
            return Ok(Some(if suffix.is_empty() {
                base
            } else {
                base.join(suffix)
            }));
        }
    }
    Ok(local::normalize(&trimmed))
}

struct Scanner<'a> {
    id: &'a str,
    provider: ProviderSpec,
    allowed_registry_hints: Vec<RegistryHint>,
    allowed_extensions: BTreeSet<String>,
    storage: PluginStorage,
    roots: BTreeSet<PathBuf>,
    rejected: BTreeSet<PathBuf>,
    deadline: Instant,
    generation: &'a AtomicU64,
    current: u64,
    mock: bool,
    reads: usize,
    bytes_left: usize,
    result: ScanResult,
}

impl<'a> Scanner<'a> {
    fn new(
        id: &'a str,
        provider: ProviderSpec,
        settings: &Settings,
        storage: PluginStorage,
        mock: bool,
        generation: &'a AtomicU64,
        current: u64,
    ) -> io::Result<Self> {
        let mut trusted = Vec::new();
        if !mock {
            for template in &provider.well_known_roots {
                let approved = settings
                    .approved_well_known_roots
                    .iter()
                    .any(|item| item.eq_ignore_ascii_case(template));
                if approved && let Some(expanded) = expand_well_known_root(template)? {
                    trusted.push(display_path(&expanded));
                }
            }
        }
        let rejected: BTreeSet<_> = settings
            .rejected_roots
            .get(&provider.id)
            .into_iter()
            .flatten()
            .chain(
                settings
                    .rejected_roots
                    .get(USER_PICKED_PROVIDER_KEY)
                    .into_iter()
                    .flatten(),
            )
            .filter_map(|path| local::normalize(path))
            .collect();
        let roots = trusted
            .iter()
            .chain(
                settings
                    .approved_roots
                    .get(&provider.id)
                    .into_iter()
                    .flatten(),
            )
            .chain(
                settings
                    .approved_roots
                    .get(USER_PICKED_PROVIDER_KEY)
                    .into_iter()
                    .flatten(),
            )
            .filter_map(|path| local::normalize(path))
            .filter(|path| !rejected.contains(path))
            .take(MAX_ROOTS)
            .collect();

        let allowed_registry_hints = provider
            .all_registry_hints()
            .into_iter()
            .filter(|hint| {
                settings
                    .approved_registry_hints
                    .contains(&hint.canonical_key())
            })
            .collect();

        let allowed_extensions = provider
            .file_extensions
            .iter()
            .map(|ext| ext.to_ascii_lowercase())
            .filter(|ext| ALLOWED_TEXT_EXTENSIONS.contains(&ext.as_str()))
            .collect();

        Ok(Self {
            id,
            provider,
            allowed_registry_hints,
            allowed_extensions,
            storage,
            roots,
            rejected,
            generation,
            current,
            mock,
            deadline: Instant::now() + Duration::from_secs(2),
            reads: 0,
            bytes_left: 8 * 1024 * 1024,
            result: ScanResult::default(),
        })
    }

    fn budget(&self) -> io::Result<()> {
        if self.generation.load(Ordering::Acquire) != self.current {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "source authorization changed",
            ));
        }
        if Instant::now() >= self.deadline || self.reads > 1024 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "source read budget reached",
            ));
        }
        Ok(())
    }

    fn allowed(&mut self, path: &str) -> io::Result<PathBuf> {
        self.reads += 1;
        self.budget()?;
        let path = local::normalize(path)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid library path"))?;
        if !self.roots.iter().any(|root| local::is_within(&path, root))
            || self
                .rejected
                .iter()
                .any(|root| local::is_within(&path, root))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "library path has no grant",
            ));
        }
        Ok(path)
    }

    fn match_registry_hint(
        &self,
        hive: RegistryHive,
        path: &str,
        values: &[&str],
        wow64: RegistryWow64,
        enumerate_subkeys: bool,
    ) -> Option<RegistryHint> {
        let normalized_path = path.trim().replace('/', "\\").trim_matches('\\').to_owned();
        let matched = self.allowed_registry_hints.iter().find(|hint| {
            hint.hive == hive
                && hint.enumerate_subkeys == enumerate_subkeys
                && hint
                    .normalized_path()
                    .eq_ignore_ascii_case(&normalized_path)
                && wow64_allowed(hint.wow64, wow64)
                && values.iter().all(|requested| {
                    hint.values
                        .iter()
                        .any(|declared| declared.eq_ignore_ascii_case(requested))
                })
        })?;
        Some(RegistryHint {
            hive: matched.hive,
            path: matched.normalized_path(),
            values: values.iter().map(|v| (*v).to_owned()).collect(),
            wow64,
            enumerate_subkeys,
        })
    }
}

fn wow64_allowed(declared: RegistryWow64, requested: RegistryWow64) -> bool {
    declared == requested || declared == RegistryWow64::Both
}

impl Host for Scanner<'_> {
    fn read_registry(
        &mut self,
        hive: RegistryHive,
        path: &str,
        value: &str,
        wow64: RegistryWow64,
    ) -> io::Result<Option<String>> {
        self.reads += 1;
        self.budget()?;
        let Some(query) = self.match_registry_hint(hive, path, &[value], wow64, false) else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "registry key or value is not declared and approved",
            ));
        };
        if self.mock {
            return Ok(None);
        }
        let values = plugin_registry::read_values(&query)?;
        Ok(values.into_iter().next().map(|(_, val)| val))
    }

    fn enum_registry(
        &mut self,
        hive: RegistryHive,
        path: &str,
        values: &[String],
        wow64: RegistryWow64,
    ) -> io::Result<Vec<RegistrySubkey>> {
        self.reads += 1;
        self.budget()?;
        let refs: Vec<&str> = values.iter().map(String::as_str).collect();
        let Some(query) = self.match_registry_hint(hive, path, &refs, wow64, true) else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "registry subkey enumeration is not declared and approved",
            ));
        };
        if self.mock {
            return Ok(Vec::new());
        }
        plugin_registry::enum_subkeys(&query)
    }

    fn storage_get(&mut self, key: &str) -> Option<serde_json::Value> {
        self.storage.get(key).cloned()
    }

    fn storage_keys(&mut self) -> Vec<String> {
        self.storage.keys()
    }

    fn metadata_error(&mut self, path: &str, message: &str) {
        if self.result.errors.len() >= 16 {
            return;
        }
        let file = Path::new(path)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        self.result.errors.push(SourceError {
            plugin_id: self.id.into(),
            provider_id: self.provider.id.clone(),
            provider_label: self.provider.label.clone(),
            message: format!("{message}: {}", file.chars().take(96).collect::<String>()),
        });
    }

    fn roots(&mut self) -> io::Result<Vec<String>> {
        self.budget()?;
        Ok(self.roots.iter().map(|path| display_path(path)).collect())
    }

    fn approve_root(&mut self, path: &str) -> io::Result<bool> {
        self.budget()?;
        let Some(path) = local::normalize(path) else {
            return Ok(false);
        };
        if self.rejected.contains(&path) {
            return Ok(false);
        }
        if self.roots.contains(&path) {
            return Ok(true);
        }
        let path = display_path(&path);
        if self.result.pending_paths.len() < MAX_ROOTS
            && !self
                .result
                .pending_paths
                .iter()
                .any(|pending| pending.path == path)
        {
            self.result.pending_paths.push(PendingPath {
                plugin_id: self.id.into(),
                provider_id: self.provider.id.clone(),
                provider_label: self.provider.label.clone(),
                path,
            });
        }
        Ok(false)
    }

    fn read_text(&mut self, path: &str) -> io::Result<Option<String>> {
        let path = self.allowed(path)?;
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| self.allowed_extensions.contains(&ext.to_ascii_lowercase()))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "metadata type is outside the grant",
            ));
        }
        let limit = self.bytes_left.min(2 * 1024 * 1024);
        match local::read(&path, limit) {
            Ok(bytes) => {
                self.bytes_left -= bytes.len();
                Ok(String::from_utf8(bytes).ok())
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::InvalidData
                        | io::ErrorKind::PermissionDenied
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    fn list_files(&mut self, directory: &str) -> io::Result<Vec<String>> {
        let path = self.allowed(directory)?;
        let _guard = match local::lock_path(&path, true) {
            Ok(guard) => guard,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::PermissionDenied
                        | io::ErrorKind::InvalidData
                ) =>
            {
                return Ok(Vec::new());
            }
            Err(error) => return Err(error),
        };
        let mut entries = Vec::new();
        for entry in fs::read_dir(path)?.take(512) {
            self.budget()?;
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_dir() || ty.is_file() {
                entries.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        entries.sort_unstable();
        Ok(entries)
    }

    fn candidate(
        &mut self,
        path: &str,
        title: &str,
        platform_id: Option<&str>,
        verified: bool,
    ) -> io::Result<bool> {
        let path = self.allowed(path)?;
        let decision =
            classify_executable(&path, DrivePolicy::FixedOrRemovable, verified, self.mock);
        if decision == Decision::Exclude {
            return Ok(false);
        }
        let count = if matches!(decision, Decision::Review(_)) {
            self.result.review.len()
        } else {
            self.result.candidates.len()
        };
        if count >= 96 {
            self.result.truncated = true;
            return Ok(false);
        }
        let normalized = display_path(&path);
        let executable = normalized
            .rsplit('\\')
            .next()
            .unwrap_or(&normalized)
            .to_owned();
        let source = GameSource::plugin(self.id, &self.provider.id, &self.provider.label);
        let display_name = title
            .chars()
            .filter(|ch| !ch.is_control())
            .take(128)
            .collect::<String>();
        let candidate = Candidate {
            game: DiscoveredGame {
                display_name: if display_name.trim().is_empty() {
                    executable.clone()
                } else {
                    display_name
                },
                executable,
                full_path: Some(normalized),
                source,
            },
            plugin_id: Some(self.id.into()),
            platform_id: platform_id
                .map(|id| id.chars().filter(|ch| !ch.is_control()).take(64).collect()),
            additional_sources: Vec::new(),
        };
        collect_candidate(&mut self.result, candidate, decision);
        Ok(true)
    }

    fn exclude(&mut self, path: &str) -> io::Result<bool> {
        let path = self.allowed(path)?;
        // A directory exclusion also applies to its descendants.
        if self
            .rejected
            .iter()
            .any(|root| local::is_within(root, &path))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "exclusion contains a rejected path",
            ));
        }
        let normalized = game_store::normalize_process_path(&display_path(&path))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid exclusion path"))?;
        if self.result.excluded_paths.contains(&normalized) {
            return Ok(true);
        }
        if self.result.excluded_paths.len() >= MAX_PROVIDER_EXCLUSIONS {
            self.result.truncated = true;
            return Ok(false);
        }
        let Ok(_handles) =
            local::lock_path(&path, true).or_else(|_| local::lock_path(&path, false))
        else {
            return Ok(false);
        };
        self.result.excluded_paths.push(normalized);
        Ok(true)
    }
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(id: &str, label: &str) -> ProviderSpec {
        ProviderSpec {
            id: id.into(),
            label: label.into(),
            ..Default::default()
        }
    }

    #[test]
    fn exclusions_cannot_cross_grants_or_cover_rejected_subtrees() {
        let fixture = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let library = fixture.path().join("library");
        let tools = library.join("Tools");
        let rejected = library.join("Private");
        let neighboring_library = fixture.path().join("library_other");
        for path in [&tools, &rejected, &neighboring_library] {
            fs::create_dir_all(path).unwrap();
        }
        let generation = AtomicU64::new(0);
        let settings = Settings {
            approved_roots: [("library".into(), vec![display_path(&library)])].into(),
            rejected_roots: [("library".into(), vec![display_path(&rejected)])].into(),
            ..Settings::default()
        };
        let mut scanner = Scanner::new(
            "test-scanner",
            provider("library", "Library"),
            &settings,
            PluginStorage::default(),
            true,
            &generation,
            0,
        )
        .unwrap();
        scanner.deadline = Instant::now() + Duration::from_secs(30);
        assert!(scanner.exclude(&display_path(&tools)).unwrap());
        assert!(
            scanner
                .exclude(&display_path(&tools).replace('\\', "/").to_uppercase())
                .unwrap()
        );
        assert_eq!(scanner.result.excluded_paths.len(), 1);
        for path in [&library, &rejected, &neighboring_library] {
            assert_eq!(
                scanner.exclude(&display_path(path)).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        assert!(
            !scanner
                .exclude(&display_path(&library.join("Missing.exe")))
                .unwrap()
        );
        for index in 1..MAX_PROVIDER_EXCLUSIONS {
            let path = tools.join(format!("{index}.exe"));
            fs::write(&path, []).unwrap();
            assert!(scanner.exclude(&display_path(&path)).unwrap());
        }
        let overflow = tools.join("overflow.exe");
        fs::write(&overflow, []).unwrap();
        assert!(!scanner.exclude(&display_path(&overflow)).unwrap());
        assert_eq!(scanner.result.excluded_paths.len(), MAX_PROVIDER_EXCLUSIONS);
        assert!(scanner.result.truncated);
    }

    #[test]
    fn expired_source_budget_leaves_other_sources_available() {
        let generation = AtomicU64::new(0);
        let settings = Settings::default();
        let mut first = Scanner::new(
            "scanner",
            provider("gog", "GOG Galaxy"),
            &settings,
            PluginStorage::default(),
            true,
            &generation,
            0,
        )
        .unwrap();
        first.deadline = Instant::now();
        assert_eq!(first.roots().unwrap_err().kind(), io::ErrorKind::TimedOut);

        let mut second = Scanner::new(
            "scanner",
            provider("itch", "itch.io"),
            &settings,
            PluginStorage::default(),
            true,
            &generation,
            0,
        )
        .unwrap();
        assert!(second.roots().unwrap().is_empty());
    }

    #[test]
    fn scanner_rejects_undeclared_registry_queries_and_allows_approved_ones() {
        let generation = AtomicU64::new(0);
        let hint = RegistryHint {
            hive: RegistryHive::Hklm,
            path: r"SOFTWARE\WOW6432Node\GOG.com\Games".into(),
            values: vec!["path".into(), "exe".into()],
            wow64: RegistryWow64::View32,
            enumerate_subkeys: true,
        };
        let spec = ProviderSpec {
            id: "gog".into(),
            label: "GOG Galaxy".into(),
            registry_enum_hints: vec![hint.clone()],
            ..Default::default()
        };
        let settings = Settings {
            approved_registry_hints: vec![hint.canonical_key()],
            ..Default::default()
        };
        let mut scanner = Scanner::new(
            "community-gog",
            spec,
            &settings,
            PluginStorage::default(),
            true,
            &generation,
            0,
        )
        .unwrap();

        // Approved enum query succeeds in mock mode (returns empty list).
        assert!(
            scanner
                .enum_registry(
                    RegistryHive::Hklm,
                    r"SOFTWARE\WOW6432Node\GOG.com\Games",
                    &["path".into()],
                    RegistryWow64::View32,
                )
                .unwrap()
                .is_empty()
        );
        // Undeclared value name is rejected.
        assert_eq!(
            scanner
                .enum_registry(
                    RegistryHive::Hklm,
                    r"SOFTWARE\WOW6432Node\GOG.com\Games",
                    &["secretToken".into()],
                    RegistryWow64::View32,
                )
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        // Undeclared path is rejected.
        assert_eq!(
            scanner
                .read_registry(
                    RegistryHive::Hkcu,
                    r"Software\Valve\Steam",
                    "SteamPath",
                    RegistryWow64::Default,
                )
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn uninstall_removes_signed_plugin_files_and_settings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("plugins");
        let installed = root.join("installed").join("sample-plugin").join("1.0.0");
        fs::create_dir_all(&installed).unwrap();
        fs::write(installed.join("plugin.lua"), "return function() end").unwrap();
        let settings = Settings {
            version: Some("1.0.0".into()),
            enabled: true,
            ..Settings::default()
        };
        write_settings(&root, "sample-plugin", settings).unwrap();
        let registry = Registry::new(true, Some(dir.path().to_path_buf()));
        let mut storage = PluginStorage::default();
        storage
            .set("key".into(), serde_json::json!("value"))
            .unwrap();
        registry.save_storage("sample-plugin", &storage).unwrap();
        assert!(storage_path(&root, "sample-plugin").unwrap().exists());

        registry.uninstall("sample-plugin").unwrap();
        assert!(!root.join("installed").join("sample-plugin").exists());
        assert!(!state_path(&root, "sample-plugin").unwrap().exists());
        assert!(!storage_path(&root, "sample-plugin").unwrap().exists());
        assert!(
            registry
                .settings("sample-plugin")
                .unwrap()
                .version
                .is_none()
        );
    }

    #[test]
    fn legacy_settings_toml_with_removed_scan_fields_still_deserializes() {
        let legacy = r#"
revision = 3
enabled = true
version = "1.0.0"
approved_permissions = ["game_discovery_read"]
scan_on_open = true

[sources]
steam = true

[[custom_directories]]
path = "D:\\Games"
enabled = true
"#;
        let parsed: Settings = toml::from_str(legacy).unwrap();
        assert_eq!(parsed.revision, 3);
        assert!(parsed.enabled);
        assert_eq!(parsed.version.as_deref(), Some("1.0.0"));
        assert_eq!(parsed.previous_version, None);
    }

    fn event_package(root: &Path, id: &str, version: &str, permissions: &[&str]) {
        let directory = root.join("installed").join(id).join(version);
        fs::create_dir_all(&directory).unwrap();
        let manifest = format!(
            "id = {id:?}\nversion = {version:?}\nhost_version = 3\nkind = \"event\"\n\
             trust_tier = \"official\"\nui_slots = [\"sidebar\"]\npermissions = {permissions:?}\n",
        );
        fs::write(directory.join("manifest.toml"), manifest).unwrap();
        fs::write(
            directory.join("plugin.lua"),
            "return { on_event = function() return {} end }",
        )
        .unwrap();
    }

    // Unit tests exercise the registry transitions at the verified package boundary.
    fn read_test_package(root: &Path, id: &str, version: &str) -> Result<LoadedPackage, Error> {
        let directory = root.join("installed").join(id).join(version);
        let files = local::read_package(&directory)?;
        Ok(LoadedPackage {
            package: PluginPackage::from_files(&files.contents, None)?,
            trust_tier: Some("official".into()),
        })
    }

    fn installed_fixture(root: &Path, id: &str, permissions: &[&str], enabled: bool) {
        event_package(root, id, "1.0.0", permissions);
        let package = read_test_package(root, id, "1.0.0").unwrap();
        let mut settings = Settings::default();
        update_package_settings(&mut settings, &package);
        if enabled {
            approve_package(&mut settings, &package);
        }
        write_settings(root, id, settings).unwrap();
    }

    fn version_ref(id: &str, version: &str, approve_scope: bool) -> PluginVersionRef {
        PluginVersionRef {
            id: id.into(),
            version: version.into(),
            approve_scope,
        }
    }

    #[test]
    #[ignore = "requires a signed fixture directory and its build-time plugin public key"]
    fn signed_batch_install_and_rollback() {
        let fixtures = PathBuf::from(std::env::var_os("LEGION_SIGNED_UPDATE_FIXTURE_DIR").unwrap());
        let dir = tempfile::tempdir().unwrap();
        let id = "signed-plugin";
        let installed = dir.path().join("plugins/installed").join(id);
        for version in ["1.0.0", "2.0.0"] {
            let target = installed.join(version);
            fs::create_dir_all(&target).unwrap();
            for file in ["manifest.toml", "plugin.lua", "package.json", "package.sig"] {
                fs::copy(fixtures.join(version).join(file), target.join(file)).unwrap();
            }
        }
        let registry = Registry::new(true, Some(dir.path().into()));
        registry.register(id, "1.0.0").unwrap();
        registry.set_installed_enabled(id, true).unwrap();
        let batch = registry
            .register_batch(&[
                version_ref("missing", "2.0.0", true),
                version_ref(id, "2.0.0", false),
            ])
            .unwrap();
        assert!(!batch.items[0].ok);
        assert!(batch.items[1].ok && batch.items[1].requires_reapproval);
        assert!(!batch.local.installed[0].enabled);
        assert_eq!(
            batch.local.installed[0].previous_version.as_deref(),
            Some("1.0.0")
        );
        assert!(batch.local.installed[0].error.is_none());

        let mut old_client = registry.settings(id).unwrap();
        old_client.previous_version = None;
        registry
            .replace(id, old_client.revision, old_client)
            .unwrap();
        assert_eq!(
            registry.settings(id).unwrap().previous_version.as_deref(),
            Some("1.0.0")
        );
        let rollback = registry.rollback(id, "1.0.0").unwrap();
        assert_eq!(rollback.installed[0].version, "1.0.0");
        assert!(!rollback.installed[0].enabled);
        assert!(rollback.installed[0].previous_version.is_none());

        let signature_path = installed.join("2.0.0/package.sig");
        let signature = fs::read(&signature_path).unwrap();
        let mut tampered = signature.clone();
        tampered[0] ^= 1;
        fs::write(&signature_path, tampered).unwrap();
        let item = version_ref(id, "2.0.0", true);
        let rejected = registry
            .register_batch(std::slice::from_ref(&item))
            .unwrap();
        assert!(!rejected.items[0].ok);
        assert_eq!(
            rejected.items[0].error.as_deref(),
            Some("invalid Ed25519 signature")
        );
        assert_eq!(
            registry.settings(id).unwrap().version.as_deref(),
            Some("1.0.0")
        );

        fs::write(signature_path, signature).unwrap();
        let approved = registry.register_batch(&[item]).unwrap();
        assert!(approved.items[0].ok && !approved.items[0].requires_reapproval);
        assert!(approved.local.installed[0].enabled);
        let rollback = registry.rollback(id, "1.0.0").unwrap();
        assert!(rollback.installed[0].enabled);
        assert_eq!(
            registry.settings(id).unwrap().approved_permissions,
            ["read_state"]
        );
    }

    #[test]
    fn batch_isolates_missing_packages_and_preserves_approval_on_unchanged_scope() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("plugins");
        installed_fixture(&root, "enabled", &["read_state"], true);
        installed_fixture(&root, "disabled", &["read_state"], false);
        event_package(&root, "enabled", "2.0.0", &["read_state"]);
        event_package(&root, "disabled", "2.0.0", &["read_state"]);
        let registry = Registry::new(true, Some(dir.path().into()));
        let items = [
            version_ref("missing", "2.0.0", true),
            version_ref("enabled", "2.0.0", false),
            version_ref("disabled", "2.0.0", true),
        ];
        let result = registry
            .register_batch_with(&items, read_test_package)
            .unwrap();
        assert!(!result.items[0].ok);
        assert!(result.items[0].error.is_some());
        assert!(
            result.items[1..]
                .iter()
                .all(|item| item.ok && !item.requires_reapproval)
        );
        let enabled = registry.settings("enabled").unwrap();
        assert_eq!(enabled.version.as_deref(), Some("2.0.0"));
        assert_eq!(enabled.previous_version.as_deref(), Some("1.0.0"));
        assert!(enabled.enabled);
        assert_eq!(enabled.approved_permissions, ["read_state"]);
        assert!(!registry.settings("disabled").unwrap().enabled);
        assert_eq!(registry.generation(), 2);
        assert_eq!(result.local.installed.len(), 2);
        assert!(
            result
                .local
                .installed
                .iter()
                .all(|item| item.previous_version.as_deref() == Some("1.0.0"))
        );

        let retry = registry
            .register_batch_with(&items[1..], read_test_package)
            .unwrap();
        assert!(retry.items.iter().all(|item| item.ok));
        assert_eq!(registry.settings("enabled").unwrap(), enabled);
        assert!(!registry.settings("disabled").unwrap().enabled);
        let downgrade = registry
            .register_batch_with(&[version_ref("enabled", "1.0.0", true)], read_test_package)
            .unwrap();
        assert!(!downgrade.items[0].ok);
        assert_eq!(registry.settings("enabled").unwrap(), enabled);
    }

    #[test]
    fn batch_validates_request_size_and_duplicate_ids_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::new(true, Some(dir.path().into()));
        for invalid in [
            vec![],
            vec![
                version_ref("sample-plugin", "1.0.0", false),
                version_ref("sample-plugin", "2.0.0", true),
            ],
            (0..=MAX_PLUGINS)
                .map(|index| version_ref(&format!("plugin-{index}"), "1.0.0", false))
                .collect(),
        ] {
            assert!(matches!(
                registry.register_batch(&invalid),
                Err(Error::Invalid)
            ));
        }
        assert_eq!(registry.generation(), 0);
    }

    #[test]
    fn changed_scope_requires_explicit_approval_and_never_accepts_unsigned_packages() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("plugins");
        for id in ["unapproved", "approved"] {
            installed_fixture(&root, id, &["read_state"], true);
            event_package(&root, id, "2.0.0", &["read_state", "set_performance"]);
        }
        let registry = Registry::new(true, Some(dir.path().into()));
        let items = [
            version_ref("unapproved", "2.0.0", false),
            version_ref("approved", "2.0.0", true),
        ];
        let before = registry.settings("approved").unwrap();
        let unsigned = registry.register_batch(&items).unwrap();
        assert!(
            unsigned
                .items
                .iter()
                .all(|item| !item.ok && item.error.is_some())
        );
        assert_eq!(registry.settings("approved").unwrap(), before);

        let result = registry
            .register_batch_with(&items, read_test_package)
            .unwrap();
        assert!(result.items[0].ok && result.items[0].requires_reapproval);
        assert!(result.items[1].ok && !result.items[1].requires_reapproval);
        let unapproved = registry.settings("unapproved").unwrap();
        assert!(!unapproved.enabled);
        assert!(unapproved.approved_permissions.is_empty());
        let approved = registry.settings("approved").unwrap();
        assert!(approved.enabled);
        assert_eq!(
            approved.approved_permissions,
            ["read_state", "set_performance"]
        );
    }

    #[test]
    fn rollback_reverifies_only_the_recorded_previous_version_and_narrows_grants() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("plugins");
        installed_fixture(&root, "sample-plugin", &["read_state"], true);
        event_package(
            &root,
            "sample-plugin",
            "2.0.0",
            &["read_state", "set_performance"],
        );
        let registry = Registry::new(true, Some(dir.path().into()));
        let item = version_ref("sample-plugin", "2.0.0", true);
        registry
            .register_batch_with(&[item], read_test_package)
            .unwrap();
        let upgraded = registry.settings("sample-plugin").unwrap();
        assert!(matches!(
            registry.rollback("sample-plugin", "0.1.0"),
            Err(Error::Invalid)
        ));
        assert!(registry.rollback("sample-plugin", "1.0.0").is_err());
        assert_eq!(registry.settings("sample-plugin").unwrap(), upgraded);

        let previous = root.join("installed/sample-plugin/1.0.0");
        fs::remove_dir_all(&previous).unwrap();
        assert!(
            registry
                .rollback_with("sample-plugin", "1.0.0", read_test_package)
                .is_err()
        );
        assert_eq!(registry.settings("sample-plugin").unwrap(), upgraded);
        event_package(&root, "sample-plugin", "1.0.0", &["read_state"]);
        fs::write(previous.join("manifest.toml"), "corrupted").unwrap();
        assert!(
            registry
                .rollback_with("sample-plugin", "1.0.0", read_test_package)
                .is_err()
        );
        assert_eq!(registry.settings("sample-plugin").unwrap(), upgraded);
        event_package(&root, "sample-plugin", "1.0.0", &["read_state"]);
        let local = registry
            .rollback_with("sample-plugin", "1.0.0", read_test_package)
            .unwrap();
        assert_eq!(local.installed[0].version, "1.0.0");
        assert_eq!(local.installed[0].previous_version, None);
        let restored = registry.settings("sample-plugin").unwrap();
        assert!(restored.enabled);
        assert_eq!(restored.approved_permissions, ["read_state"]);
        assert!(matches!(
            registry.rollback("sample-plugin", "1.0.0"),
            Err(Error::Invalid)
        ));
    }

    #[test]
    fn rollback_disables_a_version_outside_current_approval() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("plugins");
        installed_fixture(
            &root,
            "sample-plugin",
            &["read_state", "set_performance"],
            true,
        );
        event_package(&root, "sample-plugin", "2.0.0", &["read_state"]);
        let registry = Registry::new(true, Some(dir.path().into()));
        let item = version_ref("sample-plugin", "2.0.0", true);
        registry
            .register_batch_with(&[item], read_test_package)
            .unwrap();
        assert!(registry.settings("sample-plugin").unwrap().enabled);

        registry
            .rollback_with("sample-plugin", "1.0.0", read_test_package)
            .unwrap();
        let settings = registry.settings("sample-plugin").unwrap();
        assert!(!settings.enabled);
        assert!(settings.approved_permissions.is_empty());
        assert_eq!(settings.previous_version, None);
    }

    #[test]
    fn pruning_keeps_active_previous_staged_newer_and_non_version_entries() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("plugins");
        let directory = root.join("installed/sample-plugin");
        for name in [
            "1.0.0",
            "1.1.0",
            "1.2.0",
            "2.0.0",
            "2.0.0+alternate",
            "3.0.0",
            "install-staging",
            "notes",
        ] {
            fs::create_dir_all(directory.join(name)).unwrap();
        }
        fs::write(directory.join("1.3.0"), "not a directory").unwrap();
        write_settings(
            &root,
            "sample-plugin",
            Settings {
                version: Some("2.0.0".into()),
                previous_version: Some("1.2.0".into()),
                ..Settings::default()
            },
        )
        .unwrap();
        let registry = Registry::new(true, Some(dir.path().into()));
        assert_eq!(
            registry
                .prune_old_versions(&["sample-plugin".into()])
                .unwrap(),
            2
        );
        for name in [
            "1.2.0",
            "1.3.0",
            "2.0.0",
            "2.0.0+alternate",
            "3.0.0",
            "install-staging",
            "notes",
        ] {
            assert!(directory.join(name).exists(), "{name}");
        }
        for name in ["1.0.0", "1.1.0"] {
            assert!(!directory.join(name).exists(), "{name}");
        }
        fs::remove_dir(directory.join("1.2.0")).unwrap();
        assert!(
            registry.local_status().unwrap().installed[0]
                .previous_version
                .is_none()
        );
    }
}
