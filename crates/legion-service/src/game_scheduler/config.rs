use std::io;

#[cfg(any(windows, test))]
use super::GameSession;
#[cfg(any(windows, test))]
use crate::user_config;
#[cfg(any(windows, test))]
use legion_common::game_scheduler::GameSchedulerConfig;
#[cfg(any(windows, test))]
use std::path::Path;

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
pub(super) fn load_config(path: &Path) -> Result<GameSchedulerConfig, ConfigError> {
    let Some(bytes) = user_config::read(path, MAX_BYTES)? else {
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
    user_config::save(path, MAX_BYTES, toml::to_string(config)?.as_bytes())?;
    Ok(())
}

#[cfg(any(windows, test))]
pub(super) fn load_session(path: &Path) -> io::Result<Option<GameSession>> {
    user_config::read(path, MAX_BYTES)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::from))
        .transpose()
}

#[cfg(any(windows, test))]
pub(super) fn save_session(path: &Path, session: &GameSession) -> io::Result<()> {
    user_config::save(path, MAX_BYTES, &serde_json::to_vec(session)?)
}

#[cfg(any(windows, test))]
pub(super) fn clear_session(path: &Path) -> io::Result<()> {
    user_config::remove(path)
}

/// Uses the interactive user's LocalAppData unless a mock supplies an isolated directory.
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
        user_config::as_user(
            self.mock_dir.as_deref(),
            if self.mock { mock_name } else { name },
            f,
        )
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
