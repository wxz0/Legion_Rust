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
        Candidate, PendingPath, RegisteredInstall, ScanResult, Settings, Source, SourceError,
    },
};
use legion_hal::backends::{app_data, game_store, interactive_user};
use legion_plugin::discovery::{Host, Script, local};
use legion_trust::{Version, is_plugin_id, require_newer, verify_package};

mod unsigned;
use unsigned::Approvals;

const STATE_LIMIT: u64 = 32 * 1024;
const MAX_PLUGINS: usize = 16;
const MAX_ROOTS: usize = 24;
const PERMISSION: &str = "game_discovery_read";

pub struct Registry {
    isolated: Option<PathBuf>,
    mock: bool,
    access: Mutex<()>,
    generation: AtomicU64,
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
            confirming: AtomicBool::new(false),
        }
    }

    pub fn settings(&self, id: &str) -> Result<Settings, Error> {
        self.with_root(|root| read_settings(root, id))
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
                            read_selected(root, id, version, &settings, &approvals)?;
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
            let script = read_script(root, id, version)?;
            let mut settings = read_settings(root, id)?;
            if settings.local_unsigned {
                return Err(Error::Invalid);
            }
            if let Some(current) = &settings.version {
                require_newer(version, current)?;
            }
            // Approval from an old version applies only to its previously declared scope.
            if settings.approved_permissions != [PERMISSION]
                || script
                    .manifest()
                    .sources
                    .iter()
                    .any(|source| !settings.sources.contains_key(source))
            {
                settings.enabled = false;
                settings.approved_permissions.clear();
            }
            settings
                .sources
                .retain(|source, _| script.manifest().sources.contains(source));
            for &source in &script.manifest().sources {
                settings.sources.entry(source).or_insert(false);
            }
            settings.version = Some(version.into());
            write_settings(root, id, settings)
        })?;
        Ok(())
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
                || (settings.enabled && settings.approved_permissions != [PERMISSION])
                || settings.custom_directories.len() > MAX_ROOTS
            {
                return Err(Error::Invalid);
            }
            if settings.enabled || !current.local_unsigned {
                let script = read_selected(root, id, version, &current, &approvals)?;
                if settings
                    .sources
                    .keys()
                    .any(|source| !script.manifest().sources.contains(source))
                {
                    return Err(Error::Invalid);
                }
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
            for custom in &mut settings.custom_directories {
                custom.path = display_path(&local::normalize(&custom.path).ok_or(Error::Invalid)?);
            }
            if !settings.enabled {
                settings.approved_permissions.clear();
            }
            settings.revision = current.revision;
            write_settings(root, id, settings)
        })?;
        Ok(())
    }

    pub fn scan(&self, only_steam: bool) -> Result<ScanResult, Error> {
        let generation = self.generation();
        if !generation.is_multiple_of(2) {
            return Ok(ScanResult::default());
        }
        let approvals = self.scan_approvals();
        let scan =
            self.with_root(|root| self.scan_root(root, only_steam, generation, &approvals))?;
        if self.generation.load(Ordering::Acquire) != generation {
            return Ok(ScanResult::default());
        }
        Ok(scan)
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn scan_root(
        &self,
        root: &Path,
        only_steam: bool,
        generation: u64,
        approvals: &Approvals,
    ) -> Result<ScanResult, Error> {
        let directory = root.join("settings");
        let Some(_guard) = optional(local::lock_path(&directory, true))? else {
            return Ok(ScanResult::default());
        };
        let mut result = ScanResult::default();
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
                    if settings.enabled && settings.approved_permissions == [PERMISSION] =>
                {
                    settings
                }
                _ => continue,
            };
            let Some(version) = &settings.version else {
                continue;
            };
            let script = read_selected(root, id, version, &settings, approvals);
            if let Err(error) = &script {
                tracing::warn!(plugin = id, %error, "plugin skipped during game discovery");
            }
            for (&source, &enabled) in &settings.sources {
                if !enabled
                    || (only_steam && source != Source::Steam)
                    || self.generation.load(Ordering::Acquire) != generation
                {
                    continue;
                }
                let result_for_source =
                    script
                        .as_ref()
                        .map_err(ToString::to_string)
                        .and_then(|script| {
                            let mut host = Scanner::new(
                                id,
                                source,
                                &settings,
                                self.mock,
                                &self.generation,
                                generation,
                            )
                            .map_err(|error| error.to_string())?;
                            script
                                .run(source, &mut host)
                                .map_err(|error| error.to_string())?;
                            host.budget().map_err(|error| error.to_string())?;
                            Ok(host.result)
                        });
                match result_for_source {
                    Ok(scan) => {
                        result.candidates.extend(scan.candidates);
                        result.pending_paths.extend(scan.pending_paths);
                        result.errors.extend(scan.errors);
                        result.truncated |= scan.truncated;
                    }
                    Err(message) => result.errors.push(SourceError {
                        plugin_id: id.into(),
                        source,
                        message: message.chars().take(256).collect(),
                    }),
                }
            }
        }
        Ok(result)
    }

    fn update(&self, action: impl FnOnce(&Path) -> Result<(), Error>) -> Result<(), Error> {
        self.changed(|| self.with_root(action))
    }

    fn changed<T>(&self, action: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
        self.generation.fetch_add(1, Ordering::AcqRel);
        let result = action();
        self.generation.fetch_add(1, Ordering::AcqRel);
        result
    }

    fn with_root<T>(&self, action: impl FnOnce(&Path) -> Result<T, Error>) -> Result<T, Error> {
        #[cfg(test)]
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

fn read_selected(
    root: &Path,
    id: &str,
    version: &str,
    settings: &Settings,
    approvals: &Approvals,
) -> Result<Script, Error> {
    if settings.local_unsigned {
        return unsigned::read_approved(root, id, version, approvals);
    }
    read_script(root, id, version)
}

fn read_script(root: &Path, id: &str, version: &str) -> Result<Script, Error> {
    if !is_plugin_id(id) || Version::parse(version).is_err() {
        return Err(Error::Invalid);
    }
    let files = local::read_package(&root.join("installed").join(id).join(version))?;
    let package = verify_package(
        files.metadata.as_deref().ok_or(Error::Invalid)?,
        files.signature.as_deref().ok_or(Error::Invalid)?,
        files.contents,
    )?;
    if package.manifest().id != id || package.manifest().version != version {
        return Err(Error::Invalid);
    }
    Ok(Script::verified(package)?)
}

fn state_path(root: &Path, id: &str) -> Result<PathBuf, Error> {
    if !is_plugin_id(id) {
        return Err(Error::Invalid);
    }
    Ok(root.join("settings").join(format!("{id}.toml")))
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

struct Scanner<'a> {
    id: &'a str,
    source: Source,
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
        source: Source,
        settings: &Settings,
        mock: bool,
        generation: &'a AtomicU64,
        current: u64,
    ) -> io::Result<Self> {
        let trusted = match source {
            Source::Steam if !mock => game_store::steam_roots()?,
            Source::Epic if !mock => vec![display_path(
                &app_data::program_data()?.join("Epic/EpicGamesLauncher/Data/Manifests"),
            )],
            Source::CustomDir | Source::Ea => settings
                .custom_directories
                .iter()
                .filter(|entry| entry.enabled)
                .map(|entry| entry.path.clone())
                .collect(),
            _ => Vec::new(),
        };
        let rejected: BTreeSet<_> = settings
            .rejected_roots
            .get(&source)
            .into_iter()
            .flatten()
            .filter_map(|path| local::normalize(path))
            .collect();
        let roots = trusted
            .iter()
            .chain(settings.approved_roots.get(&source).into_iter().flatten())
            .filter_map(|path| local::normalize(path))
            .filter(|path| !rejected.contains(path))
            .take(MAX_ROOTS)
            .collect();
        Ok(Self {
            id,
            source,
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
}

impl Host for Scanner<'_> {
    fn registered_installs(&mut self) -> io::Result<Vec<RegisteredInstall>> {
        self.budget()?;
        if self.source == Source::Ubisoft && !self.mock {
            return game_store::ubisoft_installs();
        }
        Ok(Vec::new())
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
            source: self.source,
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
                source: self.source,
                path,
            });
        }
        Ok(false)
    }

    fn read_text(&mut self, path: &str) -> io::Result<Option<String>> {
        let path = self.allowed(path)?;
        let extensions = match self.source {
            Source::Steam => &["vdf", "acf"][..],
            Source::Epic => &["item"],
            Source::Ea => &["xml"],
            Source::Ubisoft | Source::CustomDir => &[],
        };
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| extensions.contains(&ext))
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
    ) -> io::Result<bool> {
        let path = self.allowed(path)?;
        let Some(normalized) = game_store::discovery_executable(&display_path(&path)) else {
            return Ok(false);
        };
        if local::lock_path(&path, false).is_err() {
            return Ok(false);
        }
        if self.result.candidates.len() >= 96 {
            self.result.truncated = true;
            return Ok(false);
        }
        let executable = normalized
            .rsplit('\\')
            .next()
            .unwrap_or(&normalized)
            .to_owned();
        let source = match self.source {
            Source::Steam => GameSource::Steam,
            Source::Epic => GameSource::Epic,
            Source::Ea => GameSource::Ea,
            Source::Ubisoft => GameSource::Ubisoft,
            Source::CustomDir => GameSource::CustomDir,
        };
        let display_name = title
            .chars()
            .filter(|ch| !ch.is_control())
            .take(128)
            .collect::<String>();
        self.result.candidates.push(Candidate {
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
        });
        Ok(true)
    }
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_source_budget_leaves_other_sources_available() {
        let generation = AtomicU64::new(0);
        let settings = Settings::default();
        let mut epic =
            Scanner::new("scanner", Source::Epic, &settings, true, &generation, 0).unwrap();
        epic.deadline = Instant::now();
        assert_eq!(epic.roots().unwrap_err().kind(), io::ErrorKind::TimedOut);

        let mut ea = Scanner::new("scanner", Source::Ea, &settings, true, &generation, 0).unwrap();
        assert!(ea.roots().unwrap().is_empty());
    }
}
