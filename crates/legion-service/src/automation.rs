use std::{
    io::{self, Read},
    path::Path,
    time::Duration,
};

use legion_common::{ControlAction, Snapshot, Trigger};
use serde::Deserialize;
use tokio::time::Instant;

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
    #[error("invalid automation rule {0}")]
    Invalid(usize),
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pipelines {
    #[serde(default, rename = "pipeline")]
    rules: Vec<Rule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    trigger: Trigger,
    #[serde(default)]
    executable: Option<String>,
    #[serde(default)]
    gpu_celsius_at_least: Option<i32>,
    #[serde(default = "default_cooldown")]
    cooldown_seconds: u64,
    actions: Vec<ControlAction>,
    #[serde(skip)]
    last_run: Option<Instant>,
    #[serde(skip)]
    above_threshold: bool,
}

impl Pipelines {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        const MAX_SIZE: u64 = 64 * 1024;
        let mut source = String::new();
        std::fs::File::open(path)?
            .take(MAX_SIZE + 1)
            .read_to_string(&mut source)?;
        if source.len() as u64 > MAX_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "automation configuration exceeds 64 KiB",
            )
            .into());
        }
        let parsed: Self = toml::from_str(&source)?;
        if parsed.rules.len() > 32 {
            return Err(ConfigError::Invalid(33));
        }
        for (index, rule) in parsed.rules.iter().enumerate() {
            let valid_game = match (&rule.executable, rule.trigger) {
                (Some(file), Trigger::GameStarted | Trigger::GameStopped) => {
                    file.len() <= 128
                        && file.to_ascii_lowercase().ends_with(".exe")
                        && !file.contains(['/', '\\', ':'])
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
        Ok(parsed)
    }

    pub fn samples_temperature(&self) -> bool {
        self.rules
            .iter()
            .any(|rule| rule.trigger == Trigger::Temperature)
    }

    pub fn games(&self) -> Vec<String> {
        let mut games: Vec<_> = self
            .rules
            .iter()
            .filter_map(|rule| rule.executable.as_ref())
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
                if rule.trigger != event.trigger
                    || rule.executable.as_ref().is_some_and(|name| {
                        !event
                            .executable
                            .as_ref()
                            .is_some_and(|running| name.eq_ignore_ascii_case(running))
                    })
                {
                    return None;
                }
                if let Some(threshold) = rule.gpu_celsius_at_least {
                    let reading = state.telemetry.gpu_celsius?;
                    if reading <= threshold - 4 {
                        rule.above_threshold = false;
                    }
                    if reading < threshold || rule.above_threshold {
                        return None;
                    }
                }
                if rule.last_run.is_some_and(|last| {
                    now.duration_since(last) < Duration::from_secs(rule.cooldown_seconds)
                }) {
                    return None;
                }
                rule.last_run = Some(now);
                rule.above_threshold = rule.gpu_celsius_at_least.is_some();
                Some(rule.actions.clone())
            })
            .collect()
    }
}

const fn default_cooldown() -> u64 {
    10
}
