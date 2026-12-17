//! Windows data sources for the scheduler. The Agent decides when to poll in WP-G4.
use std::io;

use legion_common::game_scheduler::{
    DiscoveredGame, GameMatchTarget, GameSchedulerConfig, GameSource,
};
use legion_common::plugin_discovery::{Candidate, ScanResult};
use legion_hal::backends::{
    game_store::{self, GameStoreCache},
    gpu,
    processes::{self, MatchIndex, ProcessInfo},
};

use super::GameObservation;

#[derive(Default)]
pub struct GameDetector {
    store: GameStoreCache,
}

pub struct Detection {
    pub games: Vec<GameObservation>,
    pub foreground_pid: Option<u32>,
}

impl GameDetector {
    pub fn config_changed(&mut self) {
        self.store.invalidate();
    }

    pub fn discover_games(&mut self) -> io::Result<Vec<DiscoveredGame>> {
        self.store.refresh().map(<[DiscoveredGame]>::to_vec)
    }

    /// This is a blocking, read-only pass. Run it from the caller's blocking worker.
    pub fn poll(&mut self, config: &GameSchedulerConfig) -> io::Result<Detection> {
        if !config.enabled {
            return Ok(Detection {
                games: Vec::new(),
                foreground_pid: None,
            });
        }
        if config.detection.use_game_config_store
            && let Err(error) = self.store.refresh()
        {
            tracing::debug!(%error, "using the last available GameConfigStore index");
        }
        let catalog = if config.detection.use_game_config_store {
            self.store.cached()
        } else {
            &[]
        };
        let mut index = MatchIndex::default();
        index
            .executables
            .extend(catalog.iter().map(|game| game.executable.to_lowercase()));
        for profile in config.profiles.iter().filter(|profile| profile.enabled) {
            let name = match &profile.match_target {
                GameMatchTarget::Executable(name) => name,
                GameMatchTarget::FullPath(path) => path.rsplit(['\\', '/']).next().unwrap_or(path),
            };
            index.executables.insert(name.to_lowercase());
        }
        if config.detection.use_discrete_gpu_processes {
            index.pids.extend(
                gpu::active_processes_without_wake()
                    .into_iter()
                    .flatten()
                    .map(|p| p.pid),
            );
        }
        let windows = if index.pids.is_empty() {
            None
        } else {
            game_store::windows_directory().ok()
        };
        let candidates = processes::enumerate_matching(&index)?;
        let games: Vec<_> = candidates
            .into_iter()
            .filter_map(|process| classify(config, catalog, &index, windows.as_deref(), process))
            .collect();
        let distinct: std::collections::BTreeSet<_> = games
            .iter()
            .map(|entry| {
                entry
                    .game
                    .full_path
                    .as_deref()
                    .unwrap_or(&entry.game.executable)
            })
            .collect();
        let foreground_pid = (distinct.len() > 1)
            .then(processes::foreground_pid)
            .flatten();
        Ok(Detection {
            games,
            foreground_pid,
        })
    }
}

pub fn merge_discovery(
    windows: Vec<DiscoveredGame>,
    mut scan: ScanResult,
    max_bytes: usize,
) -> ScanResult {
    let mut seen = std::collections::HashMap::new();
    let candidates =
        std::mem::take(&mut scan.candidates)
            .into_iter()
            .chain(windows.into_iter().map(|game| Candidate {
                game,
                plugin_id: None,
                platform_id: None,
                additional_sources: Vec::new(),
            }));
    let mut unique: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        if let Some(path) = candidate
            .game
            .full_path
            .as_deref()
            .and_then(game_store::normalize_process_path)
        {
            let index = *seen.entry(path).or_insert(unique.len());
            if let Some(existing) = unique.get_mut(index) {
                let source = candidate.game.source;
                if existing.game.source != source && !existing.additional_sources.contains(&source)
                {
                    existing.additional_sources.push(source);
                }
                continue;
            }
        }
        unique.push(candidate);
    }
    let mut available = max_bytes.saturating_sub(512);
    let truncated = &mut scan.truncated;
    let mut reserve = |size: Option<usize>| {
        if let Some(cost) = size.and_then(|bytes| bytes.checked_add(1))
            && cost <= available
        {
            available -= cost;
            return true;
        }
        *truncated = true;
        false
    };
    scan.pending_paths
        .retain(|value| reserve(serde_json::to_vec(value).ok().map(|data| data.len())));
    scan.errors
        .retain(|value| reserve(serde_json::to_vec(value).ok().map(|data| data.len())));
    scan.candidates = unique
        .into_iter()
        .filter(|candidate| reserve(serde_json::to_vec(candidate).ok().map(|data| data.len())))
        .collect();
    scan
}

fn classify(
    config: &GameSchedulerConfig,
    catalog: &[DiscoveredGame],
    index: &MatchIndex,
    windows: Option<&str>,
    process: ProcessInfo,
) -> Option<GameObservation> {
    let exe = process.exe_name;
    if config
        .excluded_executables
        .iter()
        .any(|name| name.to_lowercase() == exe)
    {
        return None;
    }
    let full_path = process
        .full_path
        .as_ref()
        .and_then(|path| game_store::normalize_process_path(&path.to_string_lossy()));
    let explicit = config
        .profiles
        .iter()
        .filter(|profile| profile.match_target.matches(&exe, full_path.as_deref()))
        .min_by_key(|profile| matches!(profile.match_target, GameMatchTarget::Executable(_)));
    let (source, display_name) = if let Some(profile) = explicit {
        if !profile.enabled {
            return None;
        } // An explicit opt-out wins over automatic sources.
        (GameSource::Profile, profile.name.clone())
    } else if let Some(game) = catalog
        .iter()
        .find(|game| full_path.is_some() && game.full_path == full_path)
    {
        (GameSource::GameConfigStore, game.display_name.clone())
    } else if index.pids.contains(&process.pid)
        && windows
            .zip(full_path.as_deref())
            .is_some_and(|(windows, path)| game_store::eligible_path(path, windows).is_some())
        && !gpu_excluded(&exe)
    {
        (
            GameSource::DiscreteGpu,
            game_store::stem_display_name(process.full_path.as_deref(), &exe),
        )
    } else {
        return None;
    };
    Some(GameObservation {
        pid: process.pid,
        game: DiscoveredGame {
            display_name,
            executable: exe,
            full_path,
            source,
        },
    })
}

fn gpu_excluded(exe: &str) -> bool {
    legion_hal::backends::memory::protected_executable(exe)
        || matches!(
            exe,
            "obs64.exe"
                | "obs32.exe"
                | "chrome.exe"
                | "msedge.exe"
                | "firefox.exe"
                | "brave.exe"
                | "opera.exe"
                | "discord.exe"
                | "steam.exe"
                | "steamwebhelper.exe"
                | "epicgameslauncher.exe"
                | "epicwebhelper.exe"
                | "wallpaper32.exe"
                | "wallpaper64.exe"
                | "blender.exe"
                | "code.exe"
                | "ms-teams.exe"
                | "textinputhost.exe"
                | "searchhost.exe"
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use legion_common::game_scheduler::{GameProfile, GameProfileOverride};

    #[test]
    fn discovery_merges_sources_for_one_executable_and_keeps_distinct_choices() {
        let game = |path: &str, source| DiscoveredGame {
            display_name: "Example".into(),
            executable: path.rsplit(['/', '\\']).next().unwrap().into(),
            full_path: Some(path.into()),
            source,
        };
        let candidate = |path, source| Candidate {
            game: game(path, source),
            plugin_id: Some("game-library-scanner".into()),
            platform_id: None,
            additional_sources: Vec::new(),
        };
        let scan = ScanResult {
            candidates: vec![
                candidate(r"D:\Games\Example\Game.exe", GameSource::Epic),
                candidate("d:/games/example/game.exe", GameSource::Ubisoft),
                candidate(r"D:\Games\Example\GameDX12.exe", GameSource::Ubisoft),
            ],
            ..ScanResult::default()
        };
        let result = merge_discovery(
            vec![game(
                r"D:\GAMES\Example\game.exe",
                GameSource::GameConfigStore,
            )],
            scan,
            4096,
        );
        assert!(!result.truncated);
        assert_eq!(result.candidates.len(), 2);
        assert_eq!(result.candidates[0].game.source, GameSource::Epic);
        assert_eq!(
            result.candidates[0].additional_sources,
            [GameSource::Ubisoft, GameSource::GameConfigStore]
        );
        assert_eq!(result.candidates[1].game.executable, "GameDX12.exe");
    }

    fn process(name: &str, path: Option<&str>) -> ProcessInfo {
        ProcessInfo {
            pid: 42,
            exe_name: name.into(),
            full_path: path.map(Into::into),
        }
    }

    #[test]
    fn store_requires_full_path_and_gpu_excludes_background_renderers() {
        let config = GameSchedulerConfig::default();
        let catalog = [DiscoveredGame {
            display_name: "Game".into(),
            executable: "game.exe".into(),
            full_path: Some(r"c:\games\game.exe".into()),
            source: GameSource::GameConfigStore,
        }];
        let index = MatchIndex::default();
        assert!(
            classify(
                &config,
                &catalog,
                &index,
                Some(r"c:\windows"),
                process("game.exe", None)
            )
            .is_none()
        );
        assert!(
            classify(
                &config,
                &catalog,
                &index,
                Some(r"c:\windows"),
                process("game.exe", Some(r"D:\Apps\game.exe"))
            )
            .is_none()
        );
        let hit = classify(
            &config,
            &catalog,
            &index,
            Some(r"c:\windows"),
            process("game.exe", Some(r"C:\Games\GAME.EXE")),
        )
        .unwrap();
        assert_eq!(hit.game.source, GameSource::GameConfigStore);
        let index = MatchIndex {
            pids: [42].into(),
            ..Default::default()
        };
        assert!(
            classify(
                &config,
                &[],
                &index,
                Some(r"c:\windows"),
                process("obs64.exe", Some(r"C:\Apps\obs64.exe"))
            )
            .is_none()
        );
        let hit = classify(
            &config,
            &[],
            &index,
            Some(r"c:\windows"),
            process("game.exe", Some(r"C:\Games\game.exe")),
        )
        .unwrap();
        assert_eq!(hit.game.source, GameSource::DiscreteGpu);
    }

    #[test]
    fn full_path_profile_overrides_basename_and_can_opt_out() {
        let build = |id: &str, enabled, match_target| GameProfile {
            id: id.into(),
            name: id.into(),
            enabled,
            match_target,
            overrides: GameProfileOverride::default(),
        };
        let config = GameSchedulerConfig {
            profiles: vec![
                build("base", true, GameMatchTarget::Executable("game.exe".into())),
                build(
                    "excluded",
                    false,
                    GameMatchTarget::FullPath(r"C:\Games\game.exe".into()),
                ),
            ],
            ..Default::default()
        };
        let index = MatchIndex::default();
        assert!(
            classify(
                &config,
                &[],
                &index,
                Some(r"c:\windows"),
                process("game.exe", Some(r"C:\Games\game.exe"))
            )
            .is_none()
        );
        let hit = classify(
            &config,
            &[],
            &index,
            Some(r"c:\windows"),
            process("game.exe", Some(r"D:\Game\game.exe")),
        )
        .unwrap();
        assert_eq!(hit.game.source, GameSource::Profile);
    }
}
