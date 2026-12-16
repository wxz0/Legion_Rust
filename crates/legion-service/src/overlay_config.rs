use std::{io, path::PathBuf};

use legion_common::overlay::OverlayConfig;

use crate::user_config;

const MAX_BYTES: u64 = 16 * 1024;

#[derive(Clone)]
pub struct OverlayFiles {
    mock: bool,
    mock_dir: Option<PathBuf>,
}

impl OverlayFiles {
    pub fn new(mock: bool, mock_dir: Option<PathBuf>) -> Self {
        Self {
            mock,
            mock_dir: mock_dir.filter(|_| mock),
        }
    }

    fn name(&self) -> &'static str {
        if self.mock {
            "overlay.mock.toml"
        } else {
            "overlay.toml"
        }
    }

    pub fn load(&self) -> io::Result<OverlayConfig> {
        user_config::as_user(self.mock_dir.as_deref(), self.name(), |path| {
            let Some(bytes) = user_config::read(path, MAX_BYTES)? else {
                return Ok(OverlayConfig::default());
            };
            let config: OverlayConfig =
                toml::from_str(std::str::from_utf8(&bytes).map_err(io::Error::other)?)
                    .map_err(io::Error::other)?;
            config.validate().map_err(io::Error::other)?;
            Ok(config)
        })
    }

    pub fn save(&self, config: &OverlayConfig) -> io::Result<()> {
        config.validate().map_err(io::Error::other)?;
        let data = toml::to_string(config).map_err(io::Error::other)?;
        user_config::as_user(self.mock_dir.as_deref(), self.name(), |path| {
            user_config::save(path, MAX_BYTES, data.as_bytes())
        })
    }
}
