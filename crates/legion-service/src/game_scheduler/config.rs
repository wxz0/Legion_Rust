use std::io;

#[cfg(any(windows, test))]
use super::GameSession;
#[cfg(any(windows, test))]
use legion_common::game_scheduler::GameSchedulerConfig;
#[cfg(any(windows, test))]
use std::{fs, io::Read, path::Path};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Parse(#[from] toml::de::Error),
    #[error(transparent)]
    Serialize(#[from] toml::ser::Error),
    #[error("invalid game scheduler configuration: {0}")]
    Invalid(&'static str),
}

#[cfg(any(windows, test))]
const MAX_BYTES: u64 = 128 * 1024;

#[cfg(any(windows, test))]
fn check_path(path: &Path) -> io::Result<()> {
    // Walk all ancestors, not only the LegionRust directory. No privileged file operations
    // are done here: Windows callers additionally use the limited interactive-user token.
    for candidate in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        let info = match candidate.symlink_metadata() {
            Ok(info) => info,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        #[cfg(windows)]
        let redirected = std::os::windows::fs::MetadataExt::file_attributes(&info) & 0x400 != 0;
        #[cfg(not(windows))]
        let redirected = info.file_type().is_symlink();
        if redirected
            || if candidate == path {
                !info.is_file()
            } else {
                !info.is_dir()
            }
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "redirected or invalid scheduler path",
            ));
        }
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn oversized() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "scheduler file exceeds 128 KiB")
}

#[cfg(any(windows, test))]
fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    check_path(path)?;
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(oversized());
    }
    Ok(Some(bytes))
}

#[cfg(any(windows, test))]
fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(oversized());
    }
    crate::automation::write_atomic_file(path, bytes, check_path)
}

#[cfg(any(windows, test))]
pub(super) fn load_config(path: &Path) -> Result<GameSchedulerConfig, ConfigError> {
    let Some(bytes) = read(path)? else {
        return Ok(GameSchedulerConfig::default());
    };
    let source = std::str::from_utf8(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let config: GameSchedulerConfig = toml::from_str(source)?;
    config.validate().map_err(ConfigError::Invalid)?;
    Ok(config)
}

#[cfg(any(windows, test))]
pub(super) fn save_config(path: &Path, config: &GameSchedulerConfig) -> Result<(), ConfigError> {
    config.validate().map_err(ConfigError::Invalid)?;
    save(path, toml::to_string(config)?.as_bytes())?;
    Ok(())
}

#[cfg(any(windows, test))]
pub(super) fn load_session(path: &Path) -> io::Result<Option<GameSession>> {
    read(path)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::from))
        .transpose()
}

#[cfg(any(windows, test))]
pub(super) fn save_session(path: &Path, session: &GameSession) -> io::Result<()> {
    save(path, &serde_json::to_vec(session)?)
}

#[cfg(any(windows, test))]
pub(super) fn clear_session(path: &Path) -> io::Result<()> {
    check_path(path)?;
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Only resolves the production and mock paths under the interactive user's LocalAppData.
#[cfg(windows)]
#[derive(Clone)]
pub struct InteractiveGameFiles {
    mock: bool,
    mock_dir: Option<std::path::PathBuf>,
}

#[cfg(windows)]
impl InteractiveGameFiles {
    pub fn new(mock: bool) -> Self {
        Self {
            mock,
            mock_dir: None,
        }
    }

    pub fn isolated_mock(dir: std::path::PathBuf) -> Self {
        Self {
            mock: true,
            mock_dir: Some(dir),
        }
    }

    fn with_path<T, E: From<io::Error>>(
        &self,
        name: &str,
        mock_name: &str,
        f: impl FnOnce(&Path) -> Result<T, E>,
    ) -> Result<T, E> {
        use legion_hal::backends::{app_data, interactive_user};
        interactive_user::as_user(|| {
            let dir = match &self.mock_dir {
                Some(dir) => dir.clone(),
                None => app_data::product_data()?,
            };
            let path = dir.join(if self.mock { mock_name } else { name });
            f(&path)
        })?
    }

    pub fn load_config(&self) -> Result<GameSchedulerConfig, ConfigError> {
        self.with_path(
            "game_scheduler.toml",
            "game_scheduler.mock.toml",
            load_config,
        )
    }

    pub fn save_config(&self, config: &GameSchedulerConfig) -> Result<(), ConfigError> {
        self.with_path("game_scheduler.toml", "game_scheduler.mock.toml", |path| {
            save_config(path, config)
        })
    }
}

#[cfg(windows)]
impl super::SessionStore for InteractiveGameFiles {
    fn load(&self) -> io::Result<Option<GameSession>> {
        self.with_path("game_session.json", "game_session.mock.json", load_session)
    }

    fn save(&self, session: &GameSession) -> io::Result<()> {
        self.with_path("game_session.json", "game_session.mock.json", |path| {
            save_session(path, session)
        })
    }

    fn clear(&self) -> io::Result<()> {
        self.with_path("game_session.json", "game_session.mock.json", clear_session)
    }
}
