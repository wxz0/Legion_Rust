use super::*;
use i_slint_backend_testing::ElementHandle;
use slint::{PhysicalSize, platform::PointerEventButton};

fn snapshot(live: Option<OverlayStatus>) -> Box<Snapshot> {
    Box::new(
        serde_json::from_value(serde_json::json!({
            "mock": true,
            "conflicts": [],
            "extensions": { "overlay": live, "automation": [], "plugin_log": [] }
        }))
        .unwrap(),
    )
}

fn initialized_window() -> AppWindow {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    // Tall enough that the overlay tab below the scheduler status card is fully laid out.
    window.window().set_size(PhysicalSize::new(1020, 1500));
    window.show().unwrap();
    window
}

#[test]
fn overlay_editor_is_only_available_inside_game_scheduling() {
    let window = initialized_window();
    let state = Rc::new(RefCell::new(ViewState::default()));
    bind(&window, &state, |_| true);
    let device = window.global::<Device>();
    let element = |label| ElementHandle::find_by_accessible_label(&window, label).next();
    let click = |label| {
        element(label)
            .expect(label)
            .mock_single_click(PointerEventButton::Left)
    };

    state.borrow_mut().update(&window, *snapshot(None));
    assert!(element("风扇 1：无读数").is_some());
    assert!(element("实时概览").is_none());
    assert!(element("悬浮监控").is_none());
    click("自动化调度");
    assert_eq!(device.get_page(), crate::Page::Automation);
    assert!(device.get_game_tab());
    assert!(!device.get_overlay_detail());
    assert!(element("调度设置").is_none());
    assert!(element("悬浮监控").is_some());
    assert!(!device.get_overlay_live().supported);
    assert!(element("启用悬浮监控").is_none());

    let live = OverlayStatus {
        enabled: true,
        visible: true,
        config_revision: 4,
        ..Default::default()
    };
    state.borrow_mut().update(&window, *snapshot(Some(live)));
    // The overlay settings live in their own tab.
    assert!(element("启用悬浮监控").is_none());
    click("悬浮监控");
    assert!(device.get_overlay_detail());
    assert!(element("启用悬浮监控").is_some());
    assert!(element("风扇 1：无读数").is_none());

    refresh(&mut state.borrow_mut(), &device, true, |_| true);
    state.borrow_mut().overlay_editor.finish(
        &device,
        Ok(Response {
            snapshot: snapshot(Some(live)),
            config: Some(Versioned {
                revision: 4,
                config: OverlayConfig {
                    enabled: true,
                    ..Default::default()
                },
            }),
        }),
    );
    assert!(element("启用悬浮监控").is_some());
    assert!(element("X 坐标").is_none());
    click("基本 FPS");
    assert!(!device.get_overlay_draft().fps);
    click("竖向样式");
    assert!(device.get_overlay_draft().vertical);
    device.invoke_overlay_option(OverlayOption::Anchor, 4);
    assert!(element("X 坐标").is_some());
    assert!(element("Y 坐标").is_some());
    assert!(element("解锁拖动位置").is_some());
    device.invoke_overlay_option(OverlayOption::X, -155);
    device.invoke_overlay_option(OverlayOption::Y, 122);
    device.invoke_overlay_option(OverlayOption::KeyIndex, 35);
    let state_guard = state.borrow();
    let draft = &state_guard.overlay_editor.draft;
    assert_eq!((draft.custom_x, draft.custom_y), (-155, 122));
    assert_eq!(draft.hotkey_key, '9');
    assert_eq!(draft.layout, OverlayLayout::Vertical);
    assert!(!draft.metrics.fps);
    drop(state_guard);

    let unlocked = OverlayStatus {
        drag_unlocked: true,
        exclusive_fullscreen: true,
        ..live
    };
    state
        .borrow_mut()
        .update(&window, *snapshot(Some(unlocked)));
    assert!(device.get_overlay_live().exclusive_fullscreen);
    assert!(element("锁定位置").is_some());
    click("游戏");
    assert!(!device.get_overlay_detail());
    assert!(element("启用悬浮监控").is_none());
    click("悬浮监控");
    assert!(device.get_overlay_detail());
    click("通用自动化规则");
    assert!(element("悬浮监控").is_none());
    assert!(element("启用悬浮监控").is_none());
    click("游戏自动调度");
    click("悬浮监控");
    assert!(device.get_overlay_detail());
    click("性能总览");
    assert_eq!(device.get_page(), crate::Page::Dashboard);
    assert!(!device.get_overlay_detail());
    assert!(element("悬浮监控").is_none());
    assert!(element("风扇 1：无读数").is_some());
}

#[test]
fn saves_debounce_keep_new_edits_and_retry_without_overwriting_external_fields() {
    let window = initialized_window();
    let device = window.global::<Device>();
    device.set_connected(true);
    let old = Versioned {
        revision: 4,
        config: OverlayConfig::default(),
    };
    let mut editor = Editor {
        base: Some(old.clone()),
        draft: old.config.clone(),
        ..Default::default()
    };
    let mut live = OverlayStatus {
        config_revision: 4,
        ..Default::default()
    };
    editor.observe(&device, Some(live));
    let requests = RefCell::new(Vec::new());
    let send = |request| {
        requests.borrow_mut().push(request);
        true
    };

    editor.edit(&device, |draft| draft.layout = OverlayLayout::Vertical);
    // Pin the clock check to a fresh edit and simulate the debounce elapsing.
    editor.refresh(&device, true, &send);
    assert!(requests.borrow().is_empty());
    editor.changed_at = Some(Instant::now() - DEBOUNCE);
    editor.refresh(&device, true, &send);
    assert!(
        matches!(requests.borrow_mut().pop(), Some(Request::Save { base, draft })
        if base == old && draft.layout == OverlayLayout::Vertical)
    );

    editor.edit(&device, |draft| draft.opacity_percent = 55);
    live.config_revision = 5;
    editor.finish(
        &device,
        Ok(Response {
            snapshot: snapshot(Some(live)),
            config: None,
        }),
    );
    assert!(device.get_overlay_dirty());
    assert_eq!(device.get_overlay_draft().opacity, 55);
    editor.changed_at = Some(Instant::now() - DEBOUNCE);
    editor.refresh(&device, false, &send);
    assert!(
        matches!(requests.borrow_mut().pop(), Some(Request::Save { base, draft })
        if base.revision == 5 && draft.opacity_percent == 55)
    );
    editor.finish(&device, Err(IpcError::Api(ApiError::OverlayChanged)));
    assert_eq!(device.get_overlay_draft().opacity, 55);
    assert!(!device.get_overlay_error().is_empty());

    assert!(editor.submit(
        &device,
        &send,
        Request::Read,
        Pending::Read { discard: None }
    ));
    assert!(matches!(requests.borrow_mut().pop(), Some(Request::Read)));
    let config = OverlayConfig {
        hotkey_key: 'Z',
        layout: OverlayLayout::Vertical,
        ..Default::default()
    };
    live.config_revision = 6;
    editor.finish(
        &device,
        Ok(Response {
            snapshot: snapshot(Some(live)),
            config: Some(Versioned {
                revision: 6,
                config,
            }),
        }),
    );
    editor.changed_at = Some(Instant::now() - DEBOUNCE);
    editor.refresh(&device, true, &send);
    assert!(
        matches!(requests.borrow_mut().pop(), Some(Request::Save { base, draft })
        if base.revision == 6 && draft.hotkey_key == 'Z' && draft.opacity_percent == 55)
    );
}
