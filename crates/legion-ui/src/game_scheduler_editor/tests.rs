use std::{cell::RefCell, rc::Rc};

use i_slint_backend_testing::ElementHandle;
use legion_common::{
    game_scheduler::{BatteryGamePolicy, DiscoveredGame, GameSchedulerPhase, GameSource},
    plugin_discovery::Candidate,
};
use slint::{ComponentHandle, Model, PhysicalSize, platform::PointerEventButton};

use super::*;
use crate::{Page, bindings::ViewState};
use legion_app::MAX_GAME_CONFIG_BYTES;

fn fixture() -> Versioned {
    Versioned {
        revision: 7,
        config: serde_json::from_value(serde_json::json!({
            "detection": { "poll_interval_ms": 6000 },
            "popup": { "notify_on_restore": false },
            "default_profile": { "battery_fallback": "balanced" },
            "profiles": [{
                "id": "game-a", "name": "Game A",
                "match_target": { "type": "executable", "value": "a.exe" },
                "battery_fallback": "skip_mode_switch", "memory_cleanup_min_percent": 76
            }]
        }))
        .unwrap(),
    }
}

fn snapshot(live: Option<GameSchedulerStatus>) -> Snapshot {
    serde_json::from_value(serde_json::json!({
        "mock": true, "conflicts": [], "extensions": { "game_scheduler": live, "automation": [], "plugin_log": [] }
    }))
    .unwrap()
}

fn window() -> AppWindow {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(720, 530));
    window.show().unwrap();
    window
}

#[test]
fn draft_edits_preserve_hidden_fields_and_validate_user_input() {
    let mut editor = Editor::default();
    editor.accept(fixture());
    assert!(!editor.dirty());
    editor.set_option(GameOption::ProfileTarget, 4);
    editor.set_option(GameOption::ProfileTouchpad, 2);
    editor.set_option(GameOption::Delay, 130);
    editor.set_text(GameText::Excluded, "launcher.exe, overlay.exe，noise.exe");
    editor.set_power_profile(true, 0);
    assert_eq!(editor.draft.validate(), Ok(()));
    assert!(editor.dirty());
    assert_eq!(editor.draft.restore_delay_seconds, 120);
    assert_eq!(
        editor.draft.excluded_executables,
        ["launcher.exe", "overlay.exe", "noise.exe"]
    );
    assert_eq!(editor.draft.detection.poll_interval_ms, 6000);
    assert!(!editor.draft.popup.notify_on_restore);
    assert_eq!(
        editor.draft.default_profile.battery_fallback,
        BatteryGamePolicy::Balanced
    );
    assert_eq!(
        editor
            .profile()
            .unwrap()
            .overrides
            .memory_cleanup_min_percent,
        Some(76)
    );
    assert_eq!(
        editor.profile().unwrap().overrides.battery_fallback,
        Some(BatteryGamePolicy::SkipModeSwitch)
    );
    assert_eq!(
        editor.profile().unwrap().overrides.touchpad_lock,
        Some(TriStateAction::Enable)
    );
    editor.accept(fixture());
    assert!(!editor.dirty());
}

#[test]
fn scanning_saves_both_sources_and_preserves_existing_match_policies() {
    let mut saved = fixture().config;
    saved.profiles[0].enabled = false;
    let report = ScanResult {
        candidates: vec![
            candidate(
                "Steam Game",
                r"C:\Games\A.exe",
                GameSource::plugin("scanner", "steam", "Steam"),
            ),
            candidate("Duplicate", "c:/games/A.EXE", GameSource::GameConfigStore),
            candidate(
                "Windows Game",
                r"D:\Games\B.exe",
                GameSource::GameConfigStore,
            ),
        ],
        ..Default::default()
    };
    assert_eq!(
        merge_scan(&mut saved, &GameSchedulerConfig::default(), &report),
        0
    );
    assert_eq!(saved.validate(), Ok(()));
    assert_eq!(saved.profiles.len(), 3);
    assert_eq!(saved.profiles[0].name, "Game A");
    assert_eq!(saved.profiles[1].name, "Steam Game");
    assert!(!saved.profiles[1].enabled);
    assert_eq!(saved.profiles[1].overrides, saved.profiles[0].overrides);
    assert_eq!(
        saved.profiles[2].match_target,
        GameMatchTarget::FullPath(r"D:\Games\B.exe".into())
    );
    saved.profiles[2].name = "My custom name".into();
    let before = saved.clone();
    assert_eq!(
        merge_scan(&mut saved, &GameSchedulerConfig::default(), &report),
        0
    );
    assert_eq!(saved, before);
}

#[test]
fn scanning_stays_under_the_serialized_config_limit() {
    let mut saved = GameSchedulerConfig::default();
    let component = "a".repeat(240);
    let directory = [component.as_str(); 4].join("\\");
    let name = "\"".repeat(120);
    let report = ScanResult {
        candidates: (0..MAX_GAME_PROFILES)
            .map(|i| {
                candidate(
                    &name,
                    &format!(r"D:\{directory}\Game-{i}.exe"),
                    GameSource::plugin("scanner", "steam", "Steam"),
                )
            })
            .collect(),
        ..Default::default()
    };
    let skipped = merge_scan(&mut saved, &GameSchedulerConfig::default(), &report);
    assert!(skipped > 0 && saved.profiles.len() < MAX_GAME_PROFILES);
    assert_eq!(saved.profiles.len() + skipped, report.candidates.len());
    assert_eq!(saved.validate(), Ok(()));
    let size = |config: &GameSchedulerConfig| serde_json::to_vec(config).unwrap().len();
    assert!(size(&saved) <= MAX_GAME_CONFIG_BYTES);
    let mut next = saved.profiles.last().unwrap().clone();
    let index = saved.profiles.len();
    next.id = format!("game-{}", index + 1);
    next.match_target = GameMatchTarget::FullPath(format!(r"D:\{directory}\Game-{index}.exe"));
    saved.profiles.push(next);
    assert!(size(&saved) > MAX_GAME_CONFIG_BYTES);
}

#[test]
fn unverified_review_requires_an_explicit_draft_addition() {
    let path = r"D:\Apps\Unknown\Unknown.exe";
    let report = ScanResult {
        review: vec![ReviewCandidate {
            candidate: candidate("Unknown", path, GameSource::GameConfigStore),
            reason: DiscoveryReview::UnverifiedGame,
        }],
        ..Default::default()
    };
    let mut saved = GameSchedulerConfig::default();
    let mut editor = Editor {
        review: report.review.clone(),
        ..Default::default()
    };
    merge_scan(&mut saved, &editor.draft, &report);
    assert!(saved.profiles.is_empty());
    editor.add_review(path).unwrap();
    editor.add_review(path).unwrap();
    assert_eq!(editor.draft.profiles.len(), 1);
    assert!(
        editor.draft.profiles[0]
            .match_target
            .same_target(&GameMatchTarget::FullPath(path.into()))
    );
    assert!(saved.profiles.is_empty());
}

#[test]
fn ignoring_review_only_changes_the_draft_and_filters_repeated_results() {
    let window = window();
    let device = window.global::<Device>();
    let path = r"D:\Apps\Unknown.exe";
    let mut editor = Editor::default();
    editor.reconcile(fixture()).unwrap();
    editor.review = vec![
        ReviewCandidate {
            candidate: candidate("Unknown", path, GameSource::GameConfigStore),
            reason: DiscoveryReview::UnverifiedGame,
        },
        ReviewCandidate {
            candidate: candidate("Other", r"E:\Apps\Unknown.exe", GameSource::GameConfigStore),
            reason: DiscoveryReview::ExecutableUnconfirmed,
        },
    ];
    editor.render(&device, None);
    let rows = device.get_game_review();
    assert_eq!(rows.row_count(), 2);
    assert_eq!(rows.row_data(0).unwrap().reason, "未能确认为游戏");
    device.set_game_scan_message("2 个程序待确认。".into());
    editor.ignore_review(path);
    editor.ignore_review(path);
    editor.render(&device, None);
    assert!(device.get_game_scan_message().is_empty());
    assert!(device.get_game_dirty());
    assert_eq!(device.get_game_ignored_count(), 1);
    assert_eq!(rows.row_count(), 1);
    assert_eq!(rows.row_data(0).unwrap().reason, "主程序待确认");
    assert_eq!(
        editor.draft.ignored_discoveries,
        [GameMatchTarget::FullPath(path.into())]
    );
    assert!(
        editor
            .base
            .as_ref()
            .unwrap()
            .config
            .ignored_discoveries
            .is_empty()
    );
    editor.draft = editor.base.as_ref().unwrap().config.clone();
    editor.render(&device, None);
    assert_eq!(rows.row_count(), 2);
    assert!(!device.get_game_dirty());
}

#[test]
fn review_actions_reject_paths_that_cannot_be_saved() {
    let path = format!(r"D:\{}Game.exe", "目录\\".repeat(150));
    let mut editor = Editor::default();
    editor.accept(fixture());
    editor.review.push(ReviewCandidate {
        candidate: candidate("Game", &path, GameSource::GameConfigStore),
        reason: DiscoveryReview::UnverifiedGame,
    });
    assert_eq!(editor.review_rows().count(), 0);
    editor.add_review(&path).unwrap();
    editor.ignore_review(&path);
    assert!(!editor.dirty());
    assert!(editor.draft.validate().is_ok());
}

#[test]
fn narrow_game_toolbar_and_review_actions_fit_while_scanning() {
    let window = window();
    let device = window.global::<Device>();
    let mut state = ViewState::default();
    state.update(&window, snapshot(Some(GameSchedulerStatus::default())));
    device.set_page(Page::Automation);
    device.set_game_tab(true);
    let editor = &mut state.game_editor;
    editor.accept(fixture());
    editor.draft.ignored_discoveries = (0..128)
        .map(|i| GameMatchTarget::Executable(format!("old{i}.exe")))
        .collect();
    let path = format!(r"D:\{}Game.exe", "LongDirectory\\".repeat(12));
    editor.review.push(ReviewCandidate {
        candidate: candidate("Game", &path, GameSource::GameConfigStore),
        reason: DiscoveryReview::UnverifiedGame,
    });
    editor.render(&device, None);
    device.set_game_scanning(true);
    let button = |label| {
        ElementHandle::find_by_accessible_label(&window, label)
            .next()
            .unwrap()
    };
    for label in ["恢复忽略项 (128)", "正在扫描…", "添加", "加入草稿", "忽略"] {
        let action = button(label);
        assert!(
            action.absolute_position().x + action.size().width <= 720.0 - 24.0,
            "{label} at {:?}, size {:?}",
            action.absolute_position(),
            action.size()
        );
    }
    assert!(
        button("恢复忽略项 (128)").absolute_position().y > button("默认策略").absolute_position().y
    );
    device.set_game_scan_message("1 个程序待确认。".into());
    editor.add_review(&path).unwrap();
    editor.render(&device, None);
    assert!(device.get_game_scan_message().is_empty());
}

fn candidate(name: &str, path: &str, source: GameSource) -> Candidate {
    Candidate {
        game: DiscoveredGame {
            display_name: name.into(),
            executable: path.rsplit(['\\', '/']).next().unwrap().into(),
            full_path: Some(path.into()),
            source,
        },
        plugin_id: None,
        platform_id: None,
        additional_sources: Vec::new(),
    }
}

#[test]
fn delay_saves_with_an_untouched_manual_draft_and_reports_invalid_match_targets() {
    let window = window();
    let device = window.global::<Device>();
    let state = Rc::new(RefCell::new(ViewState::default()));
    let requests = Rc::new(RefCell::new(Vec::new()));
    let queue = requests.clone();
    bind(&window, &state, move |request| {
        queue.borrow_mut().push(request);
        true
    });
    let snap = |config_revision| {
        Box::new(snapshot(Some(GameSchedulerStatus {
            config_revision,
            ..Default::default()
        })))
    };
    let mut initial = fixture();
    let path = r"D:\Games\Game\game.exe";
    initial.config.profiles[0].match_target = GameMatchTarget::FullPath(path.into());
    state.borrow_mut().update(&window, *snap(7));
    state.borrow_mut().game_editor.finish(
        &device,
        None,
        Ok(Response::Read(initial.clone(), snap(7))),
    );
    device.invoke_game_action(GameAction::Create);
    assert!(device.get_game_profile_expanded());
    device.invoke_game_option(GameOption::Delay, 17);
    assert_eq!(
        state.borrow().game_editor.draft.validate(),
        Err("invalid game match target")
    );
    device.invoke_game_action(GameAction::Apply);
    let Some(Request::Apply { base, draft }) = requests.borrow_mut().pop() else {
        panic!("the blank manual draft must not prevent saving the delay");
    };
    assert_eq!(*base, initial);
    assert_eq!(draft.profiles, initial.config.profiles);
    assert_eq!(draft.restore_delay_seconds, 17);
    state.borrow_mut().game_editor.finish(
        &device,
        None,
        Ok(Response::Applied(
            Versioned {
                revision: 8,
                config: draft,
            },
            snap(8),
        )),
    );
    assert_eq!(device.get_game_rows().row_count(), 2);
    assert!(device.get_game_dirty());
    assert_eq!(device.get_game_index(), 1);
    assert_eq!(device.get_game_profile().name, NEW_GAME_NAME);

    device.invoke_game_select(0);
    device.invoke_game_option(GameOption::PathMatch, 0);
    assert_eq!(device.get_game_profile().executable, "game.exe");
    device.invoke_game_text(GameText::Executable, path.into());
    device.invoke_game_action(GameAction::Apply);
    assert!(requests.borrow().is_empty());
    assert!(device.get_game_message().contains("「Game A」"));
    assert!(device.get_game_message().contains("匹配方式"));
}

#[test]
fn first_scan_and_rescan_of_thirteen_games_keep_the_profile_editor_and_draft_stable() {
    let window = window();
    window.window().set_size(PhysicalSize::new(1020, 2200));
    let device = window.global::<Device>();
    let state = Rc::new(RefCell::new(ViewState::default()));
    let requests = Rc::new(RefCell::new(Vec::new()));
    let queue = requests.clone();
    bind(&window, &state, move |request| {
        queue.borrow_mut().push(request);
        true
    });
    let snap = |config_revision| {
        Box::new(snapshot(Some(GameSchedulerStatus {
            config_revision,
            ..Default::default()
        })))
    };
    state.borrow_mut().update(&window, *snap(7));
    let initial = Versioned {
        revision: 7,
        config: GameSchedulerConfig::default(),
    };
    state
        .borrow_mut()
        .game_editor
        .finish(&device, None, Ok(Response::Read(initial, snap(7))));
    device.set_page(Page::Automation);
    let report = ScanResult {
        candidates: (1..=13)
            .map(|i| {
                candidate(
                    &format!("Game {i}"),
                    &format!(r"D:\Games\Example{i}\Example{i}.exe"),
                    GameSource::plugin("scanner", "steam", "Steam"),
                )
            })
            .collect(),
        ..Default::default()
    };
    let scan = |new_revision: Option<u32>| {
        device.invoke_game_action(GameAction::Discover);
        assert!(
            device.get_game_scanning()
                && device.get_game_browsable()
                && !device.get_game_editable()
        );
        let Some(Request::Discover {
            base,
            draft,
            clear_ignored,
        }) = requests.borrow_mut().pop()
        else {
            panic!("expected a scan request");
        };
        assert!(!clear_ignored);
        let mut saved = base.config;
        let first_added = saved.profiles.len();
        let merge_started = std::time::Instant::now();
        assert_eq!(merge_scan(&mut saved, &draft, &report), 0);
        let merge_elapsed = merge_started.elapsed();
        let added = saved.profiles.len() - first_added;
        let revision = new_revision.unwrap_or(base.revision);
        let finish_started = std::time::Instant::now();
        state.borrow_mut().game_editor.finish(
            &device,
            None,
            Ok(Response::Discover {
                report: report.clone(),
                added,
                skipped: 0,
                ignored_skipped: 0,
                cleared_ignored: false,
                current: Box::new((
                    Versioned {
                        revision,
                        config: saved,
                    },
                    snap(revision),
                )),
            }),
        );
        // Resolve the profile card's conditional layout and accessibility tree after the update.
        assert!(
            ElementHandle::find_by_accessible_label(&window, "详情 Game 2")
                .next()
                .is_some()
        );
        eprintln!(
            "13 candidates: merge {merge_elapsed:?}, UI update {:?}",
            finish_started.elapsed()
        );
        assert!(!device.get_game_scanning());
    };
    let show = |label| {
        ElementHandle::find_by_accessible_label(&window, label)
            .next()
            .unwrap()
            .invoke_accessible_default_action();
    };
    scan(Some(8));
    let profiles = device.get_game_rows();
    assert_eq!(profiles.row_count(), 13);
    assert!(!device.get_game_profile_expanded());
    show("详情 Game 1");
    assert!(device.get_game_profile_expanded());
    let match_picker = ElementHandle::find_by_accessible_label(&window, "匹配方式")
        .find(|el| el.accessible_value().is_some())
        .unwrap();
    assert_eq!(match_picker.accessible_value().as_deref(), Some("完整路径"));
    device.invoke_game_text(GameText::Name, "My first game".into());
    show("详情 My first game");
    assert!(!device.get_game_profile_expanded());
    assert!(
        ElementHandle::find_by_accessible_label(&window, "游戏名称")
            .next()
            .is_none()
    );
    show("详情 My first game");
    scan(None);
    assert_eq!(device.get_game_rows(), profiles);
    assert_eq!(profiles.row_count(), 13);
    assert_eq!(device.get_game_index(), 0);
    assert!(device.get_game_profile_expanded() && device.get_game_dirty());
    assert_eq!(device.get_game_profile().name, "My first game");
    device.invoke_game_select(1);
    assert!(!device.get_game_profile_expanded());
    assert_eq!(device.get_game_index(), 1);
}

#[test]
fn scanned_game_can_be_edited_with_the_plugin_disabled_and_draft_intact() {
    let window = window();
    let device = window.global::<Device>();
    let state = Rc::new(RefCell::new(ViewState::default()));
    let requests = Rc::new(RefCell::new(Vec::new()));
    let queue = requests.clone();
    bind(&window, &state, move |request| {
        queue.borrow_mut().push(request);
        true
    });
    state.borrow_mut().update(
        &window,
        snapshot(Some(GameSchedulerStatus {
            config_revision: 7,
            ..Default::default()
        })),
    );
    device.set_mock(false);
    state.borrow_mut().game_editor.accept(fixture());
    device.invoke_game_action(GameAction::Create);
    device.invoke_game_action(GameAction::Discover);
    let Some(Request::Discover {
        base,
        draft,
        clear_ignored,
    }) = requests.borrow_mut().pop()
    else {
        panic!("expected a background scan request");
    };
    assert!(!clear_ignored);
    let path = r"D:\Steam\Hunt Showdown\bin\win_x64\HuntGame.exe";
    let report = ScanResult {
        candidates: vec![candidate(
            "Hunt: Showdown 1896",
            path,
            GameSource::plugin("scanner", "steam", "Steam"),
        )],
        ..Default::default()
    };
    let mut saved = base.config.clone();
    assert_eq!(merge_scan(&mut saved, &draft, &report), 0);
    assert_ne!(saved.profiles[1].id, draft.profiles[1].id);
    state.borrow_mut().game_editor.finish(
        &device,
        None,
        Ok(Response::Discover {
            report,
            added: 1,
            skipped: 0,
            ignored_skipped: 0,
            cleared_ignored: false,
            current: Box::new((
                Versioned {
                    revision: 8,
                    config: saved,
                },
                Box::new(snapshot(Some(GameSchedulerStatus {
                    config_revision: 8,
                    ..Default::default()
                }))),
            )),
        }),
    );
    device.invoke_game_select(2);
    assert_eq!(device.get_game_rows().row_count(), 3);
    assert_eq!(device.get_game_profile().executable, path);
    assert!(device.get_game_profile().path_match);
    assert!(device.get_game_dirty());
    assert!(requests.borrow().is_empty());
    device.invoke_game_action(GameAction::Discard);
    assert_eq!(device.get_game_rows().row_count(), 2);
    assert_eq!(device.get_game_profile().executable, path);
    assert!(!device.get_game_dirty());
}

#[test]
fn custom_game_mode_picks_a_power_profile_and_falls_back_to_the_active_one() {
    let window = window();
    let device = window.global::<Device>();
    let mut editor = Editor::default();
    let mut snapshot: Snapshot =
        serde_json::from_value(serde_json::json!({ "mock": true })).unwrap();
    let mut extensions = legion_common::Extensions::default();
    let mut profiles = legion_common::PowerProfiles::default();
    profiles.profiles.push(legion_common::PowerProfile {
        id: "profile-1".into(),
        name: "静音".into(),
        ..Default::default()
    });
    extensions.power_profiles = Some(profiles);
    snapshot.extensions = Some(extensions);
    editor.draft.default_profile.target_mode =
        GameTargetMode::Custom(CustomThermalProfile::default());
    editor.set_power_profiles(&device, &snapshot);
    let choices = device.get_game_power_profile_choices();
    assert_eq!(
        choices.iter().collect::<Vec<_>>(),
        ["跟随生效配置", "默认配置", "静音"]
    );
    assert_eq!(device.get_game_default_power_profile(), 0);

    editor.set_power_profile(false, 2);
    let pick = |editor: &Editor| match &editor.draft.default_profile.target_mode {
        GameTargetMode::Custom(spec) => spec.power_profile.clone(),
        _ => unreachable!(),
    };
    assert_eq!(pick(&editor).as_deref(), Some("profile-1"));
    let spec = thermal(&editor.draft.default_profile.target_mode);
    assert_eq!(editor.power_profile_index(spec), 2);
    // A deleted profile shows as "follow the active profile".
    editor.set_power_profile(false, 0);
    assert_eq!(pick(&editor), None);
    if let GameTargetMode::Custom(spec) = &mut editor.draft.default_profile.target_mode {
        spec.power_profile = Some("gone".into());
    }
    let spec = thermal(&editor.draft.default_profile.target_mode);
    assert_eq!(editor.power_profile_index(spec), 0);
}

#[test]
fn game_rows_expand_inline_and_show_mode_overrides_and_running_state() {
    let window = window();
    let device = window.global::<Device>();
    let state = Rc::new(RefCell::new(ViewState::default()));
    bind(&window, &state, |_| true);
    let live = GameSchedulerStatus {
        config_revision: 7,
        ..Default::default()
    };
    state
        .borrow_mut()
        .update(&window, snapshot(Some(live.clone())));
    let mut value = fixture();
    value.config.profiles.push(GameProfile {
        id: "game-b".into(),
        name: "Game B".into(),
        enabled: true,
        match_target: GameMatchTarget::FullPath(r"D:\Games\B\b.exe".into()),
        overrides: Default::default(),
    });
    state.borrow_mut().game_editor.finish(
        &device,
        None,
        Ok(Response::Read(
            value,
            Box::new(snapshot(Some(live.clone()))),
        )),
    );
    let row = |index| device.get_game_rows().row_data(index).unwrap();
    assert_eq!(row(0).mode, "跟随默认");
    assert_eq!(row(0).overrides, 0);
    assert_eq!(row(1).executable, r"D:\Games\B\b.exe");
    assert!(!row(1).running && !row(1).has_icon);

    // Clicking a row selects and expands it; clicking it again collapses it.
    device.invoke_game_expand(1);
    assert_eq!(device.get_game_index(), 1);
    assert!(device.get_game_profile_expanded());
    device.invoke_game_expand(1);
    assert!(!device.get_game_profile_expanded());
    device.invoke_game_expand(0);
    assert_eq!(device.get_game_index(), 0);
    assert!(device.get_game_profile_expanded());

    // The profile picker is always available and switches the game to custom mode.
    device.invoke_game_option(GameOption::ProfileFn, 2);
    device.invoke_game_set_power_profile(true, 1);
    assert_eq!(row(0).mode, "自定义");
    assert_eq!(row(0).overrides, 2);
    assert_eq!(device.get_game_profile().target, 4);

    // The row switch edits the draft without opening the row.
    device.invoke_game_row_enabled(1, false);
    assert!(!row(1).enabled);
    assert!(device.get_game_dirty());
    assert_eq!(device.get_game_index(), 0);

    let running = GameSchedulerStatus {
        active_games: vec![legion_common::game_scheduler::ActiveGameSummary {
            display_name: "Game B".into(),
            executable: "B.EXE".into(),
            source: GameSource::Profile,
        }],
        ..live
    };
    state.borrow_mut().update(&window, snapshot(Some(running)));
    assert!(row(1).running && !row(0).running);
}

#[test]
fn slint_tabs_live_badge_and_legacy_fallback() {
    let window = window();
    let device = window.global::<Device>();
    let mut state = ViewState::default();
    let mut live = GameSchedulerStatus {
        enabled: true,
        phase: GameSchedulerPhase::RestorePending { remaining_secs: 4 },
        power_blocked: true,
        last_memory_reclaimed_mb: Some(64),
        ..Default::default()
    };
    state.update(&window, snapshot(Some(live.clone())));
    let element = |label| ElementHandle::find_by_accessible_label(&window, label).next();
    let badge = element("4 秒后恢复").expect("dashboard recovery badge");
    assert!(badge.absolute_position().x + badge.size().width <= 720.0);
    live.phase = GameSchedulerPhase::Active;
    state.update(&window, snapshot(Some(live.clone())));
    assert!(element("游戏中").is_some());
    live.phase = GameSchedulerPhase::PausedByUser;
    live.paused = true;
    state.update(&window, snapshot(Some(live)));
    assert!(element("调度暂停").is_some());
    element("自动化调度")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(device.get_page(), Page::Automation);
    assert!(element("恢复自动调度").is_some());
    assert_eq!(device.get_game_live().memory, "64 MB");
    element("通用自动化规则")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(!device.get_game_tab());
    assert!(element("恢复自动调度").is_none());
    state.update(&window, snapshot(None));
    element("游戏自动调度")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(device.get_game_tab());
    assert!(!device.get_game_live().supported);
    assert!(element("恢复自动调度").is_none());
}

#[test]
fn new_windows_entries_refresh_the_list_without_discarding_the_open_draft() {
    let window = window();
    let device = window.global::<Device>();
    let state = Rc::new(RefCell::new(ViewState::default()));
    let requests = Rc::new(RefCell::new(Vec::new()));
    let send = |request| {
        requests.borrow_mut().push(request);
        true
    };
    let queue = requests.clone();
    bind(&window, &state, move |request| {
        queue.borrow_mut().push(request);
        true
    });
    let snap = |config_revision| {
        snapshot(Some(GameSchedulerStatus {
            config_revision,
            ..Default::default()
        }))
    };
    let mut value = fixture();
    state.borrow_mut().update(&window, snap(7));
    state.borrow_mut().game_editor.finish(
        &device,
        None,
        Ok(Response::Read(value.clone(), Box::new(snap(7)))),
    );
    let rows = device.get_game_rows();
    device.invoke_game_action(GameAction::ToggleProfile);
    device.invoke_game_text(GameText::Name, "Unsaved custom name".into());
    value.revision = 8;
    let game = candidate(
        "New Windows game",
        r"D:\Games\New.exe",
        GameSource::GameConfigStore,
    );
    assert_eq!(
        merge_discovered_games(&mut value.config, &[], [&game.game]),
        0
    );
    state.borrow_mut().update(&window, snap(8));
    refresh(&mut state.borrow_mut(), &device, true, send);
    assert!(matches!(requests.borrow_mut().pop(), Some(Request::Read)));
    state.borrow_mut().game_editor.finish(
        &device,
        None,
        Ok(Response::Read(value.clone(), Box::new(snap(8)))),
    );
    assert!(device.get_game_dirty() && !device.get_game_stale());
    assert!(device.get_game_profile_expanded());
    assert_eq!(device.get_game_profile().name, "Unsaved custom name");
    assert_eq!(device.get_game_index(), 0);
    assert_eq!(device.get_game_rows(), rows);
    assert_eq!(rows.row_count(), 2);
    device.invoke_game_action(GameAction::Apply);
    let Some(Request::Apply { base, draft }) = requests.borrow_mut().pop() else {
        panic!("the reconciled draft must remain writable");
    };
    assert_eq!(*base, value);
    assert_eq!(draft.profiles[1], value.config.profiles[1]);
}

#[test]
fn removing_a_saved_game_excludes_it_from_manual_scans_even_before_apply() {
    let report = ScanResult {
        candidates: vec![candidate(
            "Removed game",
            "d:/GAMES/Removed.EXE",
            GameSource::plugin("scanner", "steam", "Steam"),
        )],
        ..Default::default()
    };
    let mut initial = fixture();
    initial.config.profiles[0].match_target =
        GameMatchTarget::FullPath(r"D:\Games\removed.exe".into());
    let mut editor = Editor::default();
    editor.accept(initial.clone());
    editor.remove();
    assert_eq!(
        editor.draft.ignored_discoveries,
        vec![initial.config.profiles[0].match_target.clone()]
    );
    for mut saved in [initial.config, editor.draft.clone()] {
        let original = saved.clone();
        assert_eq!(merge_scan(&mut saved, &editor.draft, &report), 0);
        assert_eq!(saved, original);
    }
}

#[test]
fn editor_fetches_on_demand_and_conflict_preserves_draft_until_reload() {
    let window = window();
    let device = window.global::<Device>();
    let state = Rc::new(RefCell::new(ViewState::default()));
    let requests = Rc::new(RefCell::new(Vec::new()));
    let send = |request| {
        requests.borrow_mut().push(request);
        true
    };
    let queue = requests.clone();
    bind(&window, &state, move |request| {
        queue.borrow_mut().push(request);
        true
    });
    let live = GameSchedulerStatus {
        config_revision: 7,
        ..Default::default()
    };
    let snap = snapshot(Some(live));
    state.borrow_mut().update(&window, snap.clone());
    refresh(&mut state.borrow_mut(), &device, false, send);
    assert!(requests.borrow().is_empty());
    refresh(&mut state.borrow_mut(), &device, true, send);
    assert!(matches!(requests.borrow_mut().pop(), Some(Request::Read)));
    state.borrow_mut().game_editor.finish(
        &device,
        None,
        Ok(Response::Read(fixture(), Box::new(snap))),
    );
    assert!(device.get_game_loaded());
    // Re-entering the page at the same revision must not re-fetch or toggle busy (avoids UI flicker).
    refresh(&mut state.borrow_mut(), &device, false, send);
    refresh(&mut state.borrow_mut(), &device, true, send);
    assert!(requests.borrow().is_empty());
    assert!(!device.get_game_busy());
    device.invoke_game_option(GameOption::Delay, 33);
    device.invoke_game_action(GameAction::Apply);
    assert!(
        matches!(requests.borrow_mut().pop(), Some(Request::Apply { base, draft }) if base.revision == 7 && draft.restore_delay_seconds == 33)
    );
    state.borrow_mut().game_editor.finish(
        &device,
        None,
        Err(IpcError::Api(ApiError::AutomationChanged)),
    );
    assert!(
        device.get_game_stale() && device.get_game_dirty() && device.get_game_policy().delay == 33
    );
    device.invoke_game_action(GameAction::Apply);
    assert!(requests.borrow().is_empty());
    device.invoke_game_action(GameAction::Discard);
    assert!(matches!(requests.borrow_mut().pop(), Some(Request::Reload)));
    assert!(
        device.get_game_policy().delay == 33,
        "preserve draft until discard read succeeds"
    );
    let live = GameSchedulerStatus {
        config_revision: 8,
        ..Default::default()
    };
    state.borrow_mut().game_editor.finish(
        &device,
        None,
        Ok(Response::Reload(
            Versioned {
                revision: 8,
                config: fixture().config,
            },
            Box::new(snapshot(Some(live))),
        )),
    );
    assert!(
        !device.get_game_dirty()
            && !device.get_game_stale()
            && device.get_game_policy().delay != 33
    );
}

#[test]
fn queued_discovery_waits_for_busy_editor_and_full_command_queue() {
    let window = window();
    let device = window.global::<Device>();
    let mut state = ViewState::default();
    let snap = || {
        snapshot(Some(GameSchedulerStatus {
            config_revision: 7,
            ..Default::default()
        }))
    };
    state.update(&window, snap());
    state.game_editor.finish(
        &device,
        None,
        Ok(Response::Read(fixture(), Box::new(snap()))),
    );
    let requests = RefCell::new(Vec::new());
    let send = |request| {
        requests.borrow_mut().push(request);
        true
    };

    state.game_editor.queue_discovery(&device);
    device.set_game_busy(true);
    refresh(&mut state, &device, false, send);
    assert!(requests.borrow().is_empty());
    assert!(device.get_library_rescan_pending());
    device.set_game_busy(false);
    device.set_library_grant_busy(true);
    refresh(&mut state, &device, false, send);
    assert!(requests.borrow().is_empty());
    assert!(device.get_library_rescan_pending());
    device.set_library_grant_busy(false);

    refresh(&mut state, &device, false, |_| false);
    assert!(device.get_library_rescan_pending());
    assert!(!device.get_game_busy());
    assert!(device.get_game_message().is_empty());
    refresh(&mut state, &device, false, send);
    assert!(matches!(
        requests.borrow_mut().pop(),
        Some(Request::Discover {
            clear_ignored: false,
            ..
        })
    ));
    assert!(device.get_game_scanning());
    assert!(!device.get_library_rescan_pending());

    // Another successful authorization during the scan is a separate pending request.
    state.game_editor.queue_discovery(&device);
    refresh(&mut state, &device, false, send);
    assert!(requests.borrow().is_empty());
    state.game_editor.finish(
        &device,
        None,
        Ok(Response::Discover {
            report: ScanResult::default(),
            added: 0,
            skipped: 0,
            ignored_skipped: 0,
            cleared_ignored: false,
            current: Box::new((fixture(), Box::new(snap()))),
        }),
    );
    assert!(device.get_library_rescan_pending());
    refresh(&mut state, &device, false, send);
    assert!(matches!(
        requests.borrow_mut().pop(),
        Some(Request::Discover { .. })
    ));
    assert!(!device.get_library_rescan_pending());
    refresh(&mut state, &device, false, send);
    assert!(requests.borrow().is_empty());
}

#[test]
fn queued_discovery_survives_revision_conflict_without_discarding_draft() {
    let window = window();
    let device = window.global::<Device>();
    let mut state = ViewState::default();
    let snap = |revision| {
        snapshot(Some(GameSchedulerStatus {
            config_revision: revision,
            ..Default::default()
        }))
    };
    state.update(&window, snap(7));
    state.game_editor.finish(
        &device,
        None,
        Ok(Response::Read(fixture(), Box::new(snap(7)))),
    );
    state.game_editor.set_text(GameText::Name, "Unsaved name");
    let requests = RefCell::new(Vec::new());
    let send = |request| {
        requests.borrow_mut().push(request);
        true
    };
    state.game_editor.queue_discovery(&device);
    refresh(&mut state, &device, true, send);
    assert!(matches!(
        requests.borrow_mut().pop(),
        Some(Request::Discover { .. })
    ));

    // A concurrent change after the request was accepted puts the scan back in the queue.
    state.game_editor.finish(
        &device,
        None,
        Err(IpcError::Api(ApiError::AutomationChanged)),
    );
    assert!(device.get_library_rescan_pending());
    assert!(device.get_game_stale());
    state.update(&window, snap(8));
    refresh(&mut state, &device, true, send);
    assert!(matches!(requests.borrow_mut().pop(), Some(Request::Read)));

    let mut current = fixture();
    current.revision = 8;
    current.config.restore_delay_seconds = 40;
    state.game_editor.finish(
        &device,
        None,
        Ok(Response::Read(current.clone(), Box::new(snap(8)))),
    );
    assert!(device.get_game_stale());
    assert_eq!(state.game_editor.draft.profiles[0].name, "Unsaved name");
    refresh(&mut state, &device, true, send);
    assert!(requests.borrow().is_empty());
    assert!(device.get_library_rescan_pending());

    // After the user resolves the conflict, the queued scan uses the latest revision.
    state.game_editor.finish(
        &device,
        None,
        Ok(Response::Reload(current.clone(), Box::new(snap(8)))),
    );
    assert!(!device.get_game_stale());
    refresh(&mut state, &device, true, send);
    assert!(matches!(
        requests.borrow_mut().pop(),
        Some(Request::Discover { base, draft, clear_ignored: false })
            if *base == current && *draft == current.config
    ));
    assert!(!device.get_library_rescan_pending());
}

#[test]
fn queued_discovery_reloads_stale_configuration_before_scanning() {
    let window = window();
    let device = window.global::<Device>();
    let mut state = ViewState::default();
    let snap = snapshot(Some(GameSchedulerStatus {
        config_revision: 7,
        ..Default::default()
    }));
    state.update(&window, snap.clone());
    state.game_editor.finish(
        &device,
        None,
        Ok(Response::Read(fixture(), Box::new(snap.clone()))),
    );
    state.game_editor.finish(
        &device,
        None,
        Err(IpcError::Api(ApiError::AutomationChanged)),
    );
    assert!(device.get_game_stale());
    assert!(!device.get_game_dirty());

    let requests = RefCell::new(Vec::new());
    let send = |request| {
        requests.borrow_mut().push(request);
        true
    };
    state.game_editor.queue_discovery(&device);
    refresh(&mut state, &device, false, send);
    assert!(matches!(requests.borrow_mut().pop(), Some(Request::Read)));
    assert!(device.get_library_rescan_pending());
    state
        .game_editor
        .finish(&device, None, Ok(Response::Read(fixture(), Box::new(snap))));
    assert!(!device.get_game_stale());
    refresh(&mut state, &device, false, send);
    assert!(matches!(
        requests.borrow_mut().pop(),
        Some(Request::Discover { .. })
    ));
    assert!(!device.get_library_rescan_pending());
}

#[test]
#[ignore = "requires the private Mock Agent started by mock_scheduler.ps1 -DesktopEditor"]
fn game_editor_mock_ipc() {
    let instance = std::env::var("LEGION_MOCK_INSTANCE").expect("private mock instance");
    assert!(
        instance
            .strip_prefix("wpg4-")
            .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    );
    let window = window();
    let device = window.global::<Device>();
    let client = Client::new(true).unwrap();
    let second = Client::new(true).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let state = Rc::new(RefCell::new(ViewState::default()));
    let requests = Rc::new(RefCell::new(Vec::new()));
    let queue = requests.clone();
    bind(&window, &state, move |request| {
        queue.borrow_mut().push(request);
        true
    });
    let flush = || {
        let request = requests.borrow_mut().pop().expect("queued game request");
        let result = runtime.block_on(run(&client, request));
        let mut state = state.borrow_mut();
        if let Some(snapshot) = state.game_editor.finish(&device, None, result) {
            state.update(&window, *snapshot);
        }
    };
    let (mut initial, _) = runtime.block_on(read(&second)).unwrap();
    initial.config.profiles.clear();
    runtime
        .block_on(second.replace_game_scheduler_config(initial.revision, initial.config))
        .unwrap();
    state
        .borrow_mut()
        .update(&window, runtime.block_on(client.snapshot()).unwrap());
    device.set_page(Page::Automation);
    refresh(&mut state.borrow_mut(), &device, true, |request| {
        requests.borrow_mut().push(request);
        true
    });
    flush();
    assert!(device.get_game_loaded());
    device.invoke_game_action(GameAction::Discover);
    flush();
    assert_eq!(device.get_game_rows().row_count(), 1);
    assert!(!device.get_game_dirty());
    assert_eq!(
        runtime
            .block_on(client.game_scheduler_config())
            .unwrap()
            .profiles
            .len(),
        1
    );
    assert!(
        device
            .get_game_profile()
            .executable
            .ends_with("legion-mock-game.exe")
    );
    device.invoke_game_option(GameOption::Delay, 13);
    device.invoke_game_action(GameAction::Apply);
    flush();
    assert_eq!(
        runtime
            .block_on(client.game_scheduler_config())
            .unwrap()
            .restore_delay_seconds,
        13
    );
    device.invoke_game_text(GameText::Name, "WP-G5 scanned game".into());
    device.invoke_game_action(GameAction::Apply);
    flush();
    assert!(!device.get_game_dirty());
    let (base, _) = runtime.block_on(read(&second)).unwrap();
    assert_eq!(base.config.profiles[0].name, "WP-G5 scanned game");
    device.invoke_game_option(GameOption::Delay, 14);
    let mut discovered = base.config;
    let extra = candidate(
        "Another game",
        r"D:\Games\Extra.exe",
        GameSource::GameConfigStore,
    );
    merge_discovered_games(&mut discovered, &[], [&extra.game]);
    runtime
        .block_on(second.replace_game_scheduler_config(base.revision, discovered))
        .unwrap();
    device.invoke_game_action(GameAction::Apply);
    flush();
    assert!(!device.get_game_dirty() && !device.get_game_stale());
    assert_eq!(device.get_game_rows().row_count(), 2);
    let config = runtime.block_on(client.game_scheduler_config()).unwrap();
    assert_eq!(config.restore_delay_seconds, 14);
    assert_eq!(config.profiles[1].name, "Another game");
    device.invoke_game_select(1);
    device.invoke_game_action(GameAction::Remove);
    device.invoke_game_action(GameAction::Apply);
    flush();
    let (base, _) = runtime.block_on(read(&second)).unwrap();
    assert_eq!(base.config.profiles.len(), 1);
    assert_eq!(
        base.config.ignored_discoveries,
        vec![config.profiles[1].match_target.clone()]
    );
    device.invoke_game_option(GameOption::Delay, 15);
    let mut external = base.config;
    external.restore_delay_seconds = 11;
    runtime
        .block_on(second.replace_game_scheduler_config(base.revision, external))
        .unwrap();
    device.invoke_game_action(GameAction::Apply);
    flush();
    assert!(device.get_game_stale() && device.get_game_dirty());
    assert_eq!(device.get_game_policy().delay, 15);
    assert_eq!(
        runtime
            .block_on(client.game_scheduler_config())
            .unwrap()
            .restore_delay_seconds,
        11
    );
    device.invoke_game_action(GameAction::Discard);
    flush();
    assert_eq!(device.get_game_policy().delay, 11);
    device.invoke_game_action(GameAction::Preview);
    flush();
    assert!(!device.get_game_error());
}

#[test]
fn discover_restore_clears_ignored_list_and_recovers_removed_games() {
    let window = window();
    let device = window.global::<Device>();
    let state = Rc::new(RefCell::new(ViewState::default()));
    let requests = Rc::new(RefCell::new(Vec::new()));
    let queue = requests.clone();
    bind(&window, &state, move |request| {
        queue.borrow_mut().push(request);
        true
    });
    let live = GameSchedulerStatus {
        config_revision: 10,
        ..Default::default()
    };
    state
        .borrow_mut()
        .update(&window, snapshot(Some(live.clone())));

    let mut initial = fixture();
    initial.revision = 10;
    initial.config.profiles.clear();
    initial
        .config
        .ignored_discoveries
        .push(GameMatchTarget::FullPath(r"D:\Games\Restored.exe".into()));
    state.borrow_mut().game_editor.accept(initial);
    state.borrow_mut().game_editor.render(&device, None);
    assert_eq!(device.get_game_rows().row_count(), 0);
    assert_eq!(device.get_game_ignored_count(), 1);

    // User also has an unsaved edit when triggering restore-scan.
    device.invoke_game_option(GameOption::Delay, 12);
    assert!(device.get_game_dirty());

    device.invoke_game_action(GameAction::DiscoverRestore);
    let Some(Request::Discover {
        base,
        mut draft,
        clear_ignored,
    }) = requests.borrow_mut().pop()
    else {
        panic!("expected a restore discovery request");
    };
    assert!(clear_ignored);

    let report = ScanResult {
        candidates: vec![candidate(
            "Restored Game",
            r"D:\Games\Restored.exe",
            GameSource::plugin("scanner", "steam", "Steam"),
        )],
        ..Default::default()
    };
    let mut saved = base.config.clone();
    saved.ignored_discoveries.clear();
    draft.ignored_discoveries.clear();
    assert_eq!(merge_scan(&mut saved, &draft, &report), 0);
    assert_eq!(saved.profiles.len(), 1);

    state.borrow_mut().game_editor.finish(
        &device,
        None,
        Ok(Response::Discover {
            report,
            added: 1,
            skipped: 0,
            ignored_skipped: 0,
            cleared_ignored: true,
            current: Box::new((
                Versioned {
                    revision: 11,
                    config: saved,
                },
                Box::new(snapshot(Some(GameSchedulerStatus {
                    config_revision: 11,
                    ..live
                }))),
            )),
        }),
    );

    assert!(!device.get_game_stale());
    assert_eq!(device.get_game_ignored_count(), 0);
    assert_eq!(device.get_game_rows().row_count(), 1);
    assert_eq!(device.get_game_policy().delay, 12);
    assert!(device.get_game_scan_message().contains("已恢复忽略列表"));
}
