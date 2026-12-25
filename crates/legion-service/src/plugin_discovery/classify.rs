use std::path::Path;

use legion_common::{
    game_scheduler::DiscoveredGame,
    plugin_discovery::{
        Candidate, DiscoveryReview, ReviewCandidate, ScanResult, is_known_non_game_executable,
        is_launcher_executable, is_non_launcher_auxiliary_executable,
    },
};
use legion_hal::backends::{
    exe_inspect::{self, DrivePolicy, ExecutableProfile, PeSubsystem},
    game_store::{self, GameStoreCache},
    interactive_user,
};
use legion_plugin::discovery::local;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Decision {
    Include,
    Review(DiscoveryReview),
    Exclude,
}

/// The caller authorizes the path and runs under the interactive user's token.
pub(super) fn classify_executable(
    path: &Path,
    drives: DrivePolicy,
    verified: bool,
    mock: bool,
) -> Decision {
    let Some(path) = path.to_str() else {
        return Decision::Exclude;
    };
    let Some(normalized) = local::normalize(path) else {
        return Decision::Exclude;
    };
    if normalized
        .extension()
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("exe"))
        || is_excluded_name(path)
    {
        return Decision::Exclude;
    }
    if mock {
        if game_store::windows_directory()
            .ok()
            .and_then(|windows| game_store::eligible_path(path, &windows))
            .is_none()
            || local::lock_path(&normalized, false).is_err()
        {
            return Decision::Exclude;
        }
        return mock_decision(path);
    }
    exe_inspect::inspect(&normalized, drives).map_or(Decision::Exclude, |profile| {
        classify_profile(path, &profile, verified)
    })
}

fn is_excluded_name(name: &str) -> bool {
    is_known_non_game_executable(name) || is_non_launcher_auxiliary_executable(name)
}

fn mock_decision(name: &str) -> Decision {
    if is_excluded_name(name) {
        Decision::Exclude
    } else if is_launcher_executable(name) {
        Decision::Review(DiscoveryReview::LauncherOrAuxiliary)
    } else {
        Decision::Include
    }
}

fn classify_profile(name: &str, profile: &ExecutableProfile, verified: bool) -> Decision {
    if is_excluded_name(name) || profile.excludes_game_discovery() {
        return Decision::Exclude;
    }
    if is_launcher_executable(name) || profile.launcher {
        return Decision::Review(DiscoveryReview::LauncherOrAuxiliary);
    }
    if profile.subsystem != Some(PeSubsystem::WindowsGui) {
        return Decision::Review(DiscoveryReview::ExecutableUnconfirmed);
    }
    if verified
        || (profile.has_game_engine_or_middleware
            && (!profile.has_desktop_framework || profile.has_game_engine))
    {
        Decision::Include
    } else {
        Decision::Review(DiscoveryReview::UnverifiedGame)
    }
}

pub fn classify_windows_games(games: Vec<DiscoveredGame>, mock: bool) -> ScanResult {
    if mock {
        return collect_windows(games, |game| {
            game.full_path.as_deref().map_or_else(
                || mock_decision(&game.executable),
                |path| classify_executable(Path::new(path), DrivePolicy::FixedOnly, false, true),
            )
        });
    }
    match interactive_user::as_user(|| inspect_windows_games(games)) {
        Ok(scan) => scan,
        Err(error) => {
            tracing::debug!(%error, "Windows discovery inspection unavailable");
            ScanResult::default()
        }
    }
}

/// Caller supplies the interactive user context or isolated test fixtures.
fn inspect_windows_games(games: Vec<DiscoveredGame>) -> ScanResult {
    collect_windows(games, |game| {
        game.full_path.as_deref().map_or(Decision::Exclude, |path| {
            classify_executable(Path::new(path), DrivePolicy::FixedOnly, false, false)
        })
    })
}

/// Classify the profiles already captured by the Windows catalog refresh.
pub fn classify_cached_windows_games(store: &GameStoreCache) -> ScanResult {
    collect_windows(store.cached().iter().cloned(), |game| {
        game.full_path
            .as_deref()
            .and_then(|path| store.cached_profile(path))
            .map_or(Decision::Exclude, |profile| {
                classify_profile(&game.executable, profile, false)
            })
    })
}

fn collect_windows(
    games: impl IntoIterator<Item = DiscoveredGame>,
    mut decision: impl FnMut(&DiscoveredGame) -> Decision,
) -> ScanResult {
    let mut scan = ScanResult::default();
    for game in games {
        let decision = decision(&game);
        collect_candidate(
            &mut scan,
            Candidate {
                game,
                plugin_id: None,
                platform_id: None,
                additional_sources: Vec::new(),
            },
            decision,
        );
    }
    scan
}

pub(super) fn collect_candidate(scan: &mut ScanResult, candidate: Candidate, decision: Decision) {
    match decision {
        Decision::Include => scan.candidates.push(candidate),
        Decision::Review(reason) => scan.review.push(ReviewCandidate { candidate, reason }),
        Decision::Exclude => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legion_common::game_scheduler::GameSource;
    use std::fs;

    #[test]
    fn excludes_non_games_and_holds_launchers_even_if_verified() {
        let mut profile = ExecutableProfile::default();
        profile.subsystem = Some(PeSubsystem::WindowsGui);
        profile.has_game_engine_or_middleware = true;
        for name in ["obs64.exe", "示例游戏卸载程序.exe", "game_updater.exe"] {
            assert_eq!(classify_profile(name, &profile, true), Decision::Exclude);
        }
        assert_eq!(
            classify_profile("ExampleLauncher.exe", &profile, true),
            Decision::Review(DiscoveryReview::LauncherOrAuxiliary)
        );
        profile.uninstaller = true;
        assert_eq!(
            classify_profile("Example.exe", &profile, true),
            Decision::Exclude
        );
        profile.uninstaller = false;
        profile.launcher = true;
        assert_eq!(
            classify_profile("Example.exe", &profile, true),
            Decision::Review(DiscoveryReview::LauncherOrAuxiliary)
        );
        profile.subsystem = Some(PeSubsystem::WindowsConsole);
        assert_eq!(
            classify_profile("Example.exe", &profile, true),
            Decision::Exclude
        );
    }

    #[test]
    fn includes_verified_gui_games_or_games_with_sufficient_static_evidence() {
        let mut profile = ExecutableProfile::default();
        assert_eq!(
            classify_profile("Example.exe", &profile, true),
            Decision::Review(DiscoveryReview::ExecutableUnconfirmed)
        );
        profile.subsystem = Some(PeSubsystem::WindowsGui);
        assert_eq!(
            classify_profile("Example.exe", &profile, false),
            Decision::Review(DiscoveryReview::UnverifiedGame)
        );
        profile.has_desktop_framework = true;
        profile.has_game_engine_or_middleware = true;
        assert_eq!(
            classify_profile("Example.exe", &profile, false),
            Decision::Review(DiscoveryReview::UnverifiedGame)
        );
        assert_eq!(
            classify_profile("Example.exe", &profile, true),
            Decision::Include
        );
        profile.has_game_engine = true;
        assert_eq!(
            classify_profile("Example.exe", &profile, false),
            Decision::Include
        );
    }

    #[test]
    fn inspects_local_images_for_manifest_candidates_and_windows_discoveries() {
        let fixture = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let path = fixture.path().join("Example.exe");
        let mut image = [0; 1024];
        image[..2].copy_from_slice(b"MZ");
        image[0x3c] = 0x80;
        image[0x80..0x84].copy_from_slice(b"PE\0\0");
        image[0x86] = 1; // one section
        image[0x94] = 112; // optional header size
        image[0x96] = 2; // executable image
        image[0x98..0x9a].copy_from_slice(&0x20b_u16.to_le_bytes());
        image[0xd4..0xd8].copy_from_slice(&512_u32.to_le_bytes());
        image[0xdc] = 2; // Windows GUI
        fs::write(&path, image).unwrap();
        fs::write(fixture.path().join("steam_api64.dll"), []).unwrap();
        fs::write(fixture.path().join("d3d11.dll"), []).unwrap();
        assert_eq!(
            classify_executable(&path, DrivePolicy::FixedOnly, false, false),
            Decision::Review(DiscoveryReview::UnverifiedGame)
        );
        assert_eq!(
            classify_executable(&path, DrivePolicy::FixedOrRemovable, true, false),
            Decision::Include
        );
        let game = DiscoveredGame {
            display_name: "Example".into(),
            executable: "example.exe".into(),
            full_path: Some(path.to_string_lossy().into_owned()),
            source: GameSource::GameConfigStore,
        };
        // A headless Windows runner may have no desktop token for as_user.
        let windows = inspect_windows_games(vec![game.clone()]);
        assert!(windows.candidates.is_empty());
        assert_eq!(windows.review.len(), 1);
        assert_eq!(windows.review[0].reason, DiscoveryReview::UnverifiedGame);
        fs::write(fixture.path().join("UnityPlayer.dll"), []).unwrap();
        assert_eq!(
            classify_executable(&path, DrivePolicy::FixedOnly, false, false),
            Decision::Include
        );
        assert_eq!(inspect_windows_games(vec![game]).candidates.len(), 1);

        assert_eq!(
            classify_executable(
                &fixture.path().join("Missing.exe"),
                DrivePolicy::FixedOrRemovable,
                true,
                false
            ),
            Decision::Exclude
        );
    }
}
