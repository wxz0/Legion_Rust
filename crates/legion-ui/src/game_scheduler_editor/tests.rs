use std::{cell::RefCell, rc::Rc};

use i_slint_backend_testing::ElementHandle;
use legion_common::game_scheduler::{BatteryGamePolicy, GameSchedulerPhase, GameSource};
use slint::{ComponentHandle, Model, PhysicalSize, platform::PointerEventButton};

use super::*;
use crate::{Page, bindings::ViewState};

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
    editor.set_fan(true, 2);
    editor.set_fan_point(9, 5);
    assert!(editor.draft.validate().is_err(), "curve must be monotone");
    editor.set_fan_point(9, 10);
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
fn discovery_uses_normalized_full_path_and_does_not_duplicate() {
    let mut editor = Editor::default();
    editor.accept(fixture());
    let game = |path: &str| DiscoveredGame {
        display_name: "Game B".into(),
        executable: "b.exe".into(),
        full_path: Some(path.into()),
        source: GameSource::GameConfigStore,
    };
    assert_eq!(editor.create(Some(game(r"C:\Games\B.exe"))), Ok(()));
    assert_eq!(editor.draft.validate(), Ok(()));
    assert_eq!(
        editor.profile().unwrap().match_target,
        GameMatchTarget::FullPath(r"C:\Games\B.exe".into())
    );
    assert!(editor.create(Some(game("c:/games/B.EXE"))).is_err());
    assert_eq!(editor.draft.profiles.len(), 2);
    editor.remove();
    assert_eq!(editor.draft.profiles.len(), 1);
    assert_eq!(editor.selected, Some(0));
    assert!(!editor.dirty());
}

#[test]
fn custom_import_copies_reported_limits_and_effective_fan_strategy() {
    let mut custom: CustomPower = serde_json::from_value(serde_json::json!({
        "version": "v2", "active": true, "firmware_fans": [], "fan_full_speed": false,
        "fan_table": [1, 1, 2, 4, 5, 5, 6, 7, 9, 10],
        "limits": [
            { "limit": "cpu_pl1", "watts": 50, "min_watts": 20, "max_watts": 80, "step_watts": 5, "default_watts": 45 },
            { "limit": "cpu_temp_limit", "watts": 85, "min_watts": 75, "max_watts": 95, "step_watts": 0, "default_watts": 85, "steps": [75, 85, 95] }
        ]
    })).unwrap();
    let imported = copy_custom(&custom).unwrap();
    assert_eq!(
        imported.power_limits,
        vec![
            PowerSetting {
                limit: PowerLimit::CpuPl1,
                watts: 50
            },
            PowerSetting {
                limit: PowerLimit::CpuTempLimit,
                watts: 85
            }
        ]
    );
    assert_eq!(
        imported.fan_strategy,
        GameFanStrategy::Table {
            levels: custom.fan_table.unwrap()
        }
    );
    let rows = power_rows(&imported, Some(&custom));
    assert_eq!(rows[0].step, 5);
    assert_eq!(rows[1].choice_index, 1);
    custom.fan_full_speed = Some(true);
    assert_eq!(
        copy_custom(&custom).unwrap().fan_strategy,
        GameFanStrategy::FullSpeed
    );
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
    device.invoke_game_option(GameOption::Enabled, 1);
    device.invoke_game_action(GameAction::Apply);
    assert!(
        matches!(requests.borrow_mut().pop(), Some(Request::Apply { base, draft }) if base.revision == 7 && draft.enabled)
    );
    state.borrow_mut().game_editor.finish(
        &device,
        None,
        Err(IpcError::Api(ApiError::AutomationChanged)),
    );
    assert!(device.get_game_stale() && device.get_game_dirty() && device.get_game_policy().enabled);
    device.invoke_game_action(GameAction::Apply);
    assert!(requests.borrow().is_empty());
    device.invoke_game_action(GameAction::Discard);
    assert!(matches!(requests.borrow_mut().pop(), Some(Request::Read)));
    assert!(
        device.get_game_policy().enabled,
        "preserve draft until discard read succeeds"
    );
    let live = GameSchedulerStatus {
        config_revision: 8,
        ..Default::default()
    };
    state.borrow_mut().game_editor.finish(
        &device,
        None,
        Ok(Response::Read(
            Versioned {
                revision: 8,
                config: fixture().config,
            },
            Box::new(snapshot(Some(live))),
        )),
    );
    assert!(
        !device.get_game_dirty() && !device.get_game_stale() && !device.get_game_policy().enabled
    );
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
    assert_eq!(device.get_game_discoveries().row_count(), 1);
    device.invoke_game_action(GameAction::Remove);
    device.invoke_game_import(0);
    assert!(
        device
            .get_game_profile()
            .executable
            .ends_with("legion-mock-game.exe")
    );
    device.invoke_game_text(GameText::Name, "WP-G5 imported game".into());
    device.invoke_game_action(GameAction::Apply);
    flush();
    assert!(!device.get_game_dirty());
    let (base, _) = runtime.block_on(read(&second)).unwrap();
    assert_eq!(base.config.profiles[0].name, "WP-G5 imported game");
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
