use legion_common::{
    game_scheduler::{
        DiscoveredGame, GameMatchTarget, GameProfile, GameSchedulerConfig, MAX_GAME_PROFILES,
    },
    plugin_discovery::is_auxiliary_executable,
};

use crate::MAX_GAME_CONFIG_BYTES;

/// Append scan results without replacing an existing profile or exceeding the IPC frame.
pub fn merge_discovered_games<'a>(
    saved: &mut GameSchedulerConfig,
    draft_profiles: &[GameProfile],
    games: impl IntoIterator<Item = &'a DiscoveredGame>,
) -> usize {
    let mut skipped = 0;
    let mut added = 0;
    let mut config_bytes = serde_json::to_vec(saved).map_or(usize::MAX, |bytes| bytes.len());
    for game in games {
        let target = match &game.full_path {
            Some(path) => GameMatchTarget::FullPath(path.clone()),
            None => GameMatchTarget::Executable(game.executable.clone()),
        };
        if is_auxiliary_executable(&game.executable)
            || saved
                .excluded_executables
                .iter()
                .any(|name| name.eq_ignore_ascii_case(&game.executable))
            || saved
                .ignored_discoveries
                .iter()
                .any(|ignored| ignored.matches(&game.executable, game.full_path.as_deref()))
            || saved
                .profiles
                .iter()
                .chain(draft_profiles)
                .any(|profile| profile.match_target.same_target(&target))
        {
            continue;
        }
        if saved.profiles.len() >= MAX_GAME_PROFILES
            || draft_profiles.len() + added >= MAX_GAME_PROFILES
        {
            skipped += 1;
            continue;
        }
        // A more specific path should inherit an existing process-name policy.
        let previous = saved
            .profiles
            .iter()
            .find(|profile| profile.match_target.matches(&game.executable, None));
        let profile = GameProfile {
            id: (1..=saved.profiles.len() + draft_profiles.len() + 1)
                .map(|index| format!("discovered-{index}"))
                .find(|id| {
                    !saved
                        .profiles
                        .iter()
                        .chain(draft_profiles)
                        .any(|p| p.id.eq_ignore_ascii_case(id))
                })
                .expect("at least one profile ID is available"),
            name: game.display_name.clone(),
            enabled: previous.is_none_or(|profile| profile.enabled),
            match_target: target,
            overrides: previous.map_or_else(Default::default, |profile| profile.overrides.clone()),
        };
        if profile.validate(&saved.default_profile).is_err() {
            skipped += 1;
            continue;
        }
        let next_bytes = serde_json::to_vec(&profile).map_or(usize::MAX, |bytes| {
            config_bytes
                .saturating_add(bytes.len())
                .saturating_add(usize::from(!saved.profiles.is_empty()))
        });
        if next_bytes > MAX_GAME_CONFIG_BYTES {
            skipped += 1;
            continue;
        }
        config_bytes = next_bytes;
        saved.profiles.push(profile);
        added += 1;
    }
    skipped
}
