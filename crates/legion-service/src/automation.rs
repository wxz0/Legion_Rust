use std::{
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

use legion_common::{AutomationConfig, AutomationRule, ControlAction, Snapshot, Trigger};
use tokio::time::Instant;

const MAX_SIZE: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub struct AutomationEvent {
    pub trigger: Trigger,
    pub executable: Option<String>,
}

impl From<Trigger> for AutomationEvent {
    fn from(trigger: Trigger) -> Self {
        Self {
            trigger,
            executable: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Toml(#[from] toml::de::Error),
    #[error(transparent)]
    Serialize(#[from] toml::ser::Error),
    #[error("invalid automation rule {0}")]
    Invalid(usize),
}

#[derive(Default)]
pub struct Pipelines {
    rules: Vec<Rule>,
}

struct Rule {
    config: AutomationRule,
    last_run: Option<Instant>,
    above_threshold: bool,
}

impl Pipelines {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        reject_redirected_path(path)?;
        let mut source = String::new();
        std::fs::File::open(path)?
            .take(MAX_SIZE as u64 + 1)
            .read_to_string(&mut source)?;
        if source.len() > MAX_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "automation configuration exceeds 64 KiB",
            )
            .into());
        }
        let parsed: AutomationConfig = toml::from_str(&source)?;
        Self::from_rules(parsed.rules)
    }

    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        match Self::load(path) {
            Err(ConfigError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                Ok(Self::default())
            }
            result => result,
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let source = toml::to_string(&AutomationConfig {
            rules: self.rules(),
        })?;
        if source.len() > MAX_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "automation configuration exceeds 64 KiB",
            )
            .into());
        }
        write_config(path, source.as_bytes())?;
        Ok(())
    }

    pub fn from_rules(rules: Vec<AutomationRule>) -> Result<Self, ConfigError> {
        if rules.len() > 32 {
            return Err(ConfigError::Invalid(33));
        }
        for (index, rule) in rules.iter().enumerate() {
            let valid_game = match (&rule.executable, rule.trigger) {
                (Some(file), Trigger::GameStarted | Trigger::GameStopped) => {
                    file.len() <= 128
                        && file.to_ascii_lowercase().ends_with(".exe")
                        && !file.contains(['/', '\\', ':'])
                        && !file.chars().any(char::is_control)
                }
                (None, Trigger::GameStarted | Trigger::GameStopped) | (Some(_), _) => false,
                (None, _) => true,
            };
            let valid_temperature = match (rule.gpu_celsius_at_least, rule.trigger) {
                (Some(limit), Trigger::Temperature) => (30..=110).contains(&limit),
                (Some(_), _) | (None, Trigger::Temperature) => false,
                (None, _) => true,
            };
            if !valid_game
                || !valid_temperature
                || rule.actions.is_empty()
                || rule.actions.len() > 8
                || !(1..=3600).contains(&rule.cooldown_seconds)
            {
                return Err(ConfigError::Invalid(index + 1));
            }
        }
        Ok(Self {
            rules: rules
                .into_iter()
                .map(|config| Rule {
                    config,
                    last_run: None,
                    above_threshold: false,
                })
                .collect(),
        })
    }

    pub fn rules(&self) -> Vec<AutomationRule> {
        self.rules.iter().map(|rule| rule.config.clone()).collect()
    }

    pub fn samples_temperature(&self) -> bool {
        self.rules
            .iter()
            .any(|rule| rule.config.enabled && rule.config.trigger == Trigger::Temperature)
    }

    pub fn games(&self) -> Vec<String> {
        let mut games: Vec<_> = self
            .rules
            .iter()
            .filter(|rule| rule.config.enabled)
            .filter_map(|rule| rule.config.executable.as_ref())
            .map(|name| name.to_ascii_lowercase())
            .collect();
        games.sort_unstable();
        games.dedup();
        games
    }

    pub fn actions(
        &mut self,
        event: &AutomationEvent,
        state: &Snapshot,
    ) -> Vec<Vec<ControlAction>> {
        let now = Instant::now();
        self.rules
            .iter_mut()
            .filter_map(|rule| {
                let config = &rule.config;
                if !config.enabled
                    || config.trigger != event.trigger
                    || config.executable.as_ref().is_some_and(|name| {
                        !event
                            .executable
                            .as_ref()
                            .is_some_and(|running| name.eq_ignore_ascii_case(running))
                    })
                {
                    return None;
                }
                if let Some(threshold) = config.gpu_celsius_at_least {
                    let reading = state.telemetry.gpu_celsius?;
                    if reading <= threshold - 4 {
                        rule.above_threshold = false;
                    }
                    if reading < threshold || rule.above_threshold {
                        return None;
                    }
                }
                if rule.last_run.is_some_and(|last| {
                    now.duration_since(last) < Duration::from_secs(config.cooldown_seconds)
                }) {
                    return None;
                }
                rule.last_run = Some(now);
                rule.above_threshold = config.gpu_celsius_at_least.is_some();
                Some(config.actions.clone())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legion_common::PerformanceMode;

    #[test]
    fn old_rules_default_to_enabled_and_disabled_temperature_rules_do_not_poll() {
        let config: AutomationConfig = toml::from_str(
            r#"
            [[pipeline]]
            trigger = "on_ac"
            actions = [{ type = "performance", mode = "balanced" }]

            [[pipeline]]
            enabled = false
            trigger = "temperature"
            gpu_celsius_at_least = 80
            actions = [{ type = "performance", mode = "quiet" }]
        "#,
        )
        .unwrap();
        let mut pipelines = Pipelines::from_rules(config.rules).unwrap();
        let mut state = legion_hal::Hardware::snapshot(&legion_hal::MockHardware::default());
        state.telemetry.gpu_celsius = Some(90);
        assert!(!pipelines.samples_temperature());
        assert!(
            pipelines
                .actions(&Trigger::Temperature.into(), &state)
                .is_empty()
        );
        assert_eq!(
            pipelines.actions(&Trigger::OnAc.into(), &state),
            vec![vec![ControlAction::Performance {
                mode: PerformanceMode::Balanced
            },]]
        );
    }
}

// No configured file or immediate parent may be a symlink, junction or other reparse point.
fn reject_redirected_path(path: &Path) -> io::Result<()> {
    for candidate in [
        path.parent().filter(|p| !p.as_os_str().is_empty()),
        Some(path),
    ]
    .into_iter()
    .flatten()
    {
        let info = match candidate.symlink_metadata() {
            Ok(info) => info,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        #[cfg(windows)]
        let reparse = std::os::windows::fs::MetadataExt::file_attributes(&info) & 0x400 != 0;
        #[cfg(not(windows))]
        let reparse = info.file_type().is_symlink();
        if reparse || (candidate == path && !info.is_file()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing a redirected or non-file automation path",
            ));
        }
    }
    Ok(())
}

fn write_config(path: &Path, contents: &[u8]) -> io::Result<()> {
    write_atomic_file(path, contents, reject_redirected_path)
}

pub(crate) fn write_atomic_file(
    path: &Path,
    contents: &[u8],
    check_path: fn(&Path) -> io::Result<()>,
) -> io::Result<()> {
    use std::fs::{self, OpenOptions};
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    check_path(path)?;
    fs::create_dir_all(dir)?;
    check_path(path)?;
    let (temp, mut file) = loop {
        let candidate = dir.join(format!(
            ".legion-config-{}-{}.tmp",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let written = file.write_all(contents).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| {
        check_path(path)?;
        fs::rename(&temp, path)
    });
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod persistence_tests {
    use super::*;

    #[test]
    fn saves_valid_rules_and_atomically_replaces_existing_config() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "legion-automation-{}-{nonce}.toml",
            std::process::id()
        ));
        let rules = vec![AutomationRule {
            enabled: true,
            trigger: Trigger::OnAc,
            executable: None,
            gpu_celsius_at_least: None,
            cooldown_seconds: 10,
            actions: vec![ControlAction::Conservation { enabled: true }],
        }];
        assert!(
            Pipelines::load_or_default(&path)
                .unwrap()
                .rules()
                .is_empty()
        );
        Pipelines::from_rules(rules.clone())
            .unwrap()
            .save(&path)
            .unwrap();
        assert_eq!(Pipelines::load(&path).unwrap().rules(), rules);
        Pipelines::default().save(&path).unwrap();
        assert!(Pipelines::load(&path).unwrap().rules().is_empty());
        std::fs::remove_file(path).unwrap();
    }
}
