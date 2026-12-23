//! Windows data sources for the scheduler. The Agent decides when to poll in WP-G4.
use std::io;

use legion_common::GpuProcess;
use legion_common::game_scheduler::{
    DiscoveredGame, GameMatchTarget, GameSchedulerConfig, GameSource,
};
use legion_common::plugin_discovery::{Candidate, ScanResult};
use legion_hal::backends::{
    game_store, gpu,
    processes::{self, MatchIndex, ProcessInfo},
};

use super::GameObservation;

#[derive(Default)]
pub struct Detection {
    pub games: Vec<GameObservation>,
    pub foreground_pid: Option<u32>,
    pub gpu_games: Vec<GpuGameIdentity>,
    pub gpu_probed: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GpuGameIdentity {
    pid: u32,
    creation_time: u64,
}

/// This is a blocking, read-only pass. Run it from the caller's blocking worker.
pub fn poll(config: &GameSchedulerConfig, catalog: &[DiscoveredGame]) -> io::Result<Detection> {
    poll_with_gpu_cache(config, catalog, None)
}

/// Like [`poll`], optionally reusing a recently probed discrete-GPU PID list instead of
/// reopening NVAPI on every scheduler tick while a game session is already active.
pub fn poll_with_gpu_cache(
    config: &GameSchedulerConfig,
    catalog: &[DiscoveredGame],
    cached_gpu_games: Option<&[GpuGameIdentity]>,
) -> io::Result<Detection> {
    detect(
        config,
        catalog,
        cached_gpu_games,
        processes::enumerate_matching,
        gpu::active_processes_without_wake,
        || game_store::windows_directory().ok(),
    )
}

fn detect(
    config: &GameSchedulerConfig,
    catalog: &[DiscoveredGame],
    cached_gpu_games: Option<&[GpuGameIdentity]>,
    mut enumerate: impl FnMut(&MatchIndex) -> io::Result<Vec<ProcessInfo>>,
    probe_gpu: impl FnOnce() -> Option<Vec<GpuProcess>>,
    windows_directory: impl FnOnce() -> Option<String>,
) -> io::Result<Detection> {
    if !config.enabled {
        return Ok(Detection::default());
    }
    let catalog = if config.detection.use_game_config_store {
        catalog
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
    let mut gpu_probed = false;
    let candidates = if config.detection.use_discrete_gpu_processes {
        let mut reuse = None;
        if let Some(cached) = cached_gpu_games {
            index.pids.extend(cached.iter().map(|game| game.pid));
            let candidates = enumerate(&index)?;
            if cached.iter().all(|game| {
                candidates.iter().any(|process| {
                    process.pid == game.pid && process.creation_time == Some(game.creation_time)
                })
            }) {
                reuse = Some(candidates);
            }
        }
        if let Some(candidates) = reuse {
            candidates
        } else {
            // Replace the PID hints before classifying any candidates from this poll.
            index.pids = probe_gpu().into_iter().flatten().map(|p| p.pid).collect();
            gpu_probed = true;
            enumerate(&index)?
        }
    } else {
        enumerate(&index)?
    };
    let windows = (!index.pids.is_empty()).then(windows_directory).flatten();
    let mut gpu_games = Vec::new();
    let games: Vec<_> = candidates
        .into_iter()
        .filter_map(|process| {
            let creation_time = process.creation_time;
            let game = classify(config, catalog, &index, windows.as_deref(), process)?;
            if index.pids.contains(&game.pid)
                && let Some(creation_time) = creation_time
            {
                gpu_games.push(GpuGameIdentity {
                    pid: game.pid,
                    creation_time,
                });
            }
            Some(game)
        })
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
        gpu_games,
        gpu_probed,
    })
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
    } else if config
        .ignored_discoveries
        .iter()
        .any(|target| target.matches(&exe, full_path.as_deref()))
    {
        return None;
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
        let epic = GameSource::plugin("game-library-scanner", "epic", "Epic Games");
        let ubisoft = GameSource::plugin("game-library-scanner", "ubisoft", "Ubisoft Connect");
        let scan = ScanResult {
            candidates: vec![
                candidate(r"D:\Games\Example\Game.exe", epic.clone()),
                candidate("d:/games/example/game.exe", ubisoft.clone()),
                candidate(r"D:\Games\Example\GameDX12.exe", ubisoft.clone()),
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
        assert_eq!(result.candidates[0].game.source, epic);
        assert_eq!(
            result.candidates[0].additional_sources,
            [ubisoft, GameSource::GameConfigStore]
        );
        assert_eq!(result.candidates[1].game.executable, "GameDX12.exe");
    }

    fn process(name: &str, path: Option<&str>) -> ProcessInfo {
        ProcessInfo {
            pid: 42,
            exe_name: name.into(),
            full_path: path.map(Into::into),
            creation_time: None,
        }
    }

    #[test]
    fn surviving_dgpu_game_reuses_its_cached_identity() {
        let mut config = GameSchedulerConfig {
            enabled: true,
            ..Default::default()
        };
        config.detection.use_discrete_gpu_processes = true;
        let cached = [GpuGameIdentity {
            pid: 42,
            creation_time: 100,
        }];
        let result = detect(
            &config,
            &[],
            Some(&cached),
            |index| {
                assert!(index.pids.contains(&42));
                let mut game = process("cached.exe", Some(r"C:\Games\cached.exe"));
                game.creation_time = Some(100);
                Ok(vec![game])
            },
            || panic!("live cached game should not require another GPU probe"),
            || Some(r"C:\Windows".into()),
        )
        .unwrap();
        assert!(!result.gpu_probed);
        assert_eq!(result.gpu_games, cached);
        assert_eq!(result.games[0].game.source, GameSource::DiscreteGpu);
    }

    #[test]
    fn exited_or_recycled_dgpu_game_reprobes_in_the_same_pass_with_another_profile_running() {
        let mut config = GameSchedulerConfig {
            enabled: true,
            ..Default::default()
        };
        config.detection.use_discrete_gpu_processes = true;
        config.profiles.push(GameProfile {
            id: "profile".into(),
            name: "Profile".into(),
            enabled: true,
            match_target: GameMatchTarget::Executable("profile.exe".into()),
            overrides: GameProfileOverride::default(),
        });
        let cached = [GpuGameIdentity {
            pid: 42,
            creation_time: 100,
        }];
        for recycled in [false, true] {
            let result = detect(
                &config,
                &[],
                Some(&cached),
                |index| {
                    let mut profile = process("profile.exe", Some(r"C:\Games\profile.exe"));
                    profile.pid = 9;
                    let mut candidates = vec![profile];
                    if recycled && index.pids.contains(&42) {
                        let mut other = process("cached.exe", Some(r"C:\Games\cached.exe"));
                        other.creation_time = Some(200);
                        candidates.push(other);
                    }
                    if index.pids.contains(&71) {
                        let mut next = process("next.exe", Some(r"C:\Games\next.exe"));
                        next.pid = 71;
                        next.creation_time = Some(300);
                        candidates.push(next);
                    }
                    Ok(candidates)
                },
                || {
                    Some(vec![GpuProcess {
                        pid: 71,
                        name: "next.exe".into(),
                    }])
                },
                || Some(r"C:\Windows".into()),
            )
            .unwrap();
            assert!(result.gpu_probed);
            assert_eq!(
                result.games.iter().map(|game| game.pid).collect::<Vec<_>>(),
                [9, 71]
            );
            assert_eq!(
                result.gpu_games,
                [GpuGameIdentity {
                    pid: 71,
                    creation_time: 300
                }]
            );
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
