use std::cell::Cell;
use std::rc::Rc;

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{ComponentHandle, Model, PhysicalSize, platform::PointerEventButton};

use crate::{AppWindow, Device, Page, Theme, bindings::ViewState};

#[test]
fn sidebar_routes_only_supported_hardware_and_keeps_theme_available_when_collapsed() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 700));
    window.show().unwrap();
    let device = window.global::<Device>();
    let theme = window.global::<Theme>();
    let click = |label| {
        let control = ElementHandle::find_by_accessible_label(&window, label)
            .find(|element| element.size().width > 0.0)
            .expect(label);
        control.mock_single_click(PointerEventButton::Left);
    };
    let settings_btn = ElementHandle::find_by_accessible_label(&window, "设置与诊断")
        .find(|element| element.size().width > 0.0)
        .expect("设置与诊断");
    let collapse_btn = ElementHandle::find_by_accessible_label(&window, "收起侧栏")
        .find(|element| element.size().width > 0.0)
        .expect("收起侧栏");
    assert!(collapse_btn.absolute_position().y > settings_btn.absolute_position().y);
    click("收起侧栏");
    assert!(
        ElementHandle::find_by_accessible_label(&window, "展开侧栏")
            .next()
            .is_some()
    );
    assert_eq!(device.get_page(), Page::Dashboard);
    let changed = Rc::new(Cell::new(-1));
    let preference = changed.clone();
    device.on_set_theme(move |value| preference.set(value));
    theme.set_is_dark(true);
    click("切换白天模式");
    assert_eq!(changed.get(), 1);
    device.set_refresh(165);
    click("显卡与显示");
    assert_eq!(device.get_page(), Page::Gpu);
    click("自动化调度");
    assert_eq!(device.get_page(), Page::Automation);
}

#[test]
fn dashboard_shows_gpu_and_two_aligned_fan_readouts_without_a_toggle() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(720, 530));
    window.show().unwrap();

    let mut state = ViewState::default();
    let mut snapshot = serde_json::from_value::<legion_common::Snapshot>(serde_json::json!({
        "mock": false,
        "performance_mode": null,
        "conflicts": [],
        "telemetry": {
            "gpu_celsius": 61,
            "memory_percent": 48,
            "memory_used_mb": 15770,
            "memory_total_mb": 32768,
            "memory_mhz": 5200,
            "fan1_rpm": 0,
            "fan2_rpm": 1950
        }
    }))
    .unwrap();
    state.update(&window, snapshot.clone());

    let device = window.global::<Device>();
    assert_eq!(device.get_gpu_metric().value, "61 °C");
    let mem = device.get_memory_metric();
    assert_eq!(mem.value, "48 %");
    let mem_rows: Vec<_> = mem
        .rows
        .iter()
        .map(|row| (row.label.to_string(), row.value.to_string()))
        .collect();
    assert_eq!(
        mem_rows,
        [
            ("已用容量".into(), "15.4 / 32.0 GB".into()),
            ("运行频率".into(), "5200 MHz".into()),
        ]
    );
    let readout = |label| {
        ElementHandle::find_by_accessible_label(&window, label)
            .next()
            .expect(label)
    };
    let first = readout("风扇 1：0 RPM");
    let second = readout("风扇 2：1950 RPM");
    assert_eq!(first.absolute_position().y, second.absolute_position().y);
    assert!((first.size().width - second.size().width).abs() <= 1.0);
    assert!(first.absolute_position().x + first.size().width <= second.absolute_position().x);
    assert!(second.absolute_position().x + second.size().width <= 720.0);
    let cpu_title = readout("CPU");
    let gpu_title = readout("GPU");
    let mem_title = readout("内存");
    let fan_title = readout("风扇转速");
    assert!((cpu_title.absolute_position().x - mem_title.absolute_position().x).abs() <= 1.0);
    assert!((gpu_title.absolute_position().x - fan_title.absolute_position().x).abs() <= 1.0);

    snapshot.telemetry.fan1_rpm = None;
    state.update(&window, snapshot);
    assert_eq!(device.get_fan1_rpm(), "—");
    assert_eq!(device.get_fan2_rpm(), "1950");
}

#[test]
fn battery_health_shows_only_available_metrics_without_enabling_charge_controls() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    let device = window.global::<Device>();
    let mut state = ViewState::default();
    let snapshot = serde_json::from_value(serde_json::json!({
        "mock": false, "performance_mode": null,
        "advanced": { "battery_health": {
            "designed_mwh": 80_000, "full_charge_mwh": 73_600, "rate_mw": -12_800
        } }
    }))
    .unwrap();
    state.update(&window, snapshot);
    assert!(device.get_battery_visible());
    assert!(!device.get_conservation_supported());
    assert!(!device.get_rapid_supported());
    assert_eq!(device.get_always_on_usb(), -1);
    assert!(!device.get_night_charge_supported());
    assert!(!device.get_flip_to_start_supported());
    assert_eq!(device.get_instant_boot(), -1);
    let readouts = device
        .get_battery_readings()
        .iter()
        .map(|row| (row.label.to_string(), row.value.to_string()))
        .collect::<Vec<_>>();
    assert_eq!(
        readouts,
        [
            ("健康度".into(), "92.0 %".into()),
            ("满充容量".into(), "73.6 Wh".into()),
            ("设计容量".into(), "80.0 Wh".into()),
            ("放电功率".into(), "12.8 W".into()),
        ]
    );
}

#[test]
fn plugin_log_is_a_separate_view() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(720, 530));
    window.show().unwrap();
    let device = window.global::<Device>();
    device.set_page(Page::Plugins);
    device.set_plugin_log(crate::bindings::model(["test: plugin startup".into()]));
    let find = |label| ElementHandle::find_by_accessible_label(&window, label).next();
    assert!(find("test: plugin startup").is_none());
    find("运行日志")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(find("插件运行日志").is_some());
    assert!(find("test: plugin startup").is_some());
    assert!(find("热重载").is_none());
    find("插件与规则")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(find("test: plugin startup").is_none());
    assert!(find("热重载").is_some());
}

#[test]
fn automation_offers_only_supported_screen_brightness_presets() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    let device = window.global::<Device>();
    let mut state = ViewState::default();
    let mut snapshot = serde_json::from_value::<legion_common::Snapshot>(serde_json::json!({
        "mock": false, "performance_mode": null,
        "advanced": { "screen_brightness": { "percent": 75, "levels": [0, 24, 60, 75, 100] } }
    }))
    .unwrap();
    state.update(&window, snapshot.clone());
    assert!(device.get_display_visible());
    let options = device
        .get_action_options()
        .iter()
        .map(|label| label.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        options,
        [
            "内屏亮度 24%",
            "内屏亮度 60%",
            "内屏亮度 75%",
            "内屏亮度 100%"
        ]
    );
    snapshot.advanced.screen_brightness = None;
    state.update(&window, snapshot);
    assert!(!device.get_display_visible());
    assert_eq!(device.get_action_options().row_count(), 0);
}

#[test]
fn white_keyboard_exposes_only_the_hardware_levels_and_no_rgb_controls() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 700));
    window.show().unwrap();
    let device = window.global::<Device>();
    let mut state = ViewState::default();
    let find = |label| {
        ElementHandle::find_by_accessible_label(&window, label)
            .find(|element| element.size().width > 0.0)
    };
    let mut snapshot = serde_json::from_value::<legion_common::Snapshot>(serde_json::json!({
        "mock": false, "performance_mode": null, "conflicts": [],
        "advanced": { "keyboard": "white", "keyboard_brightness": 1, "white_keyboard_max_level": 2 }
    }))
    .unwrap();
    state.update(&window, snapshot.clone());
    find("键盘与外设")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(device.get_page(), Page::Keyboard);
    assert!(find("四区 RGB").is_none());
    assert!(find("应用颜色").is_none());
    assert!(find("应用亮度").is_none());
    let [off, low, high] = ["关闭", "低", "高"].map(|label| find(label).unwrap());
    assert!((off.size().width - low.size().width).abs() <= 1.0);
    assert!((high.size().width - low.size().width).abs() <= 1.0);
    let sent = Rc::new(Cell::new(-1));
    let received = sent.clone();
    device.on_set_brightness(move |level| received.set(level));
    low.mock_single_click(PointerEventButton::Left);
    assert_eq!(sent.get(), -1);
    device.set_busy(true);
    high.mock_single_click(PointerEventButton::Left);
    assert_eq!(sent.get(), -1);
    device.set_busy(false);
    high.mock_single_click(PointerEventButton::Left);
    assert_eq!(sent.get(), 2);
    assert_eq!(device.get_brightness(), 1);
    snapshot.advanced.keyboard_brightness = Some(2);
    state.update(&window, snapshot.clone());
    assert_eq!(device.get_brightness(), 2);
    snapshot.advanced.keyboard_brightness = Some(1);
    snapshot.advanced.white_keyboard_max_level = Some(1);
    state.update(&window, snapshot.clone());
    assert!(find("开启").is_some());
    assert!(find("高").is_none());
    assert_eq!(device.get_action_options().row_count(), 2);

    snapshot.advanced.keyboard = Some(legion_common::KeyboardKind::FourZone);
    snapshot.advanced.white_keyboard_max_level = None;
    state.update(&window, snapshot.clone());
    assert!(find("四区 RGB").is_some());
    snapshot.advanced.keyboard = None;
    snapshot.advanced.keyboard_brightness = None;
    state.update(&window, snapshot);
    assert!(find("键盘与外设").is_none());
}

#[test]
fn custom_page_maps_temperature_discrete_steps_and_fan_draft() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 700));
    window.show().unwrap();
    let mut state = ViewState::default();
    let snapshot = serde_json::from_value(serde_json::json!({
        "mock": true, "conflicts": [], "advanced": { "custom_power": {
            "version": "v2", "active": true, "firmware_fans": [], "fan_full_speed": false,
            "fan_table": [1,2,3,4,5,6,10,10,10,10], "limits": [
                { "limit":"cpu_temp_limit", "watts":100, "min_watts":85, "max_watts":100, "step_watts":1, "default_watts":100 },
                { "limit":"gpu_boost", "watts":15, "min_watts":0, "max_watts":25, "step_watts":0, "default_watts":0, "steps":[0,5,15,25] }
            ]
        } }
    })).unwrap();
    state.update(&window, snapshot);
    let device = window.global::<Device>();
    device.set_page(Page::Performance);
    assert_eq!(device.get_mode(), 3);
    assert!(device.get_has_thermal_limits());
    assert!(device.get_has_power_limits());
    let temperature = device.get_limits().row_data(0).unwrap();
    assert!(temperature.thermal);
    assert_eq!(temperature.unit, "°C");
    let boost = device.get_limits().row_data(1).unwrap();
    assert_eq!(boost.choices.iter().collect::<Vec<_>>(), [0, 5, 15, 25]);
    assert_eq!(boost.choice_index, 2);
    assert_eq!(device.get_fan_draft().row_count(), 10);
    assert_eq!(device.get_fan_full_speed(), 0);
    let old_plot = device.get_fan_plot();
    crate::bindings::set_fan_draft(&device, Some(legion_common::DEFAULT_FAN_TABLE));
    assert!(device.get_fan_dirty());
    assert_ne!(device.get_fan_plot(), old_plot);
}

#[test]
fn battery_settings_are_independent_and_dates_are_optional() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    let device = window.global::<Device>();
    let mut view = ViewState::default();
    let snapshot = serde_json::from_value(serde_json::json!({
        "mock": false,
        "advanced": {
            "always_on_usb": "on_when_sleeping",
            "battery_night_charge": false,
            "instant_boot": "ac_adapter_and_usb_power_delivery",
            "battery_health": { "temp_deci_c": 238, "manufacture_date": "2023-12-11" }
        }
    }))
    .unwrap();
    view.update(&window, snapshot);
    assert_eq!(device.get_always_on_usb(), 1);
    assert!(device.get_night_charge_supported());
    assert!(!device.get_night_charge());
    assert!(!device.get_flip_to_start_supported());
    assert_eq!(device.get_instant_boot(), 3);
    let values: Vec<_> = device
        .get_battery_readings()
        .iter()
        .map(|row| row.value.to_string())
        .collect();
    assert_eq!(values, ["23.8 °C", "2023-12-11"]);
}

#[test]
fn logo_light_can_keep_keyboard_page_visible_without_a_keyboard_backend() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 700));
    window.show().unwrap();
    let device = window.global::<Device>();
    let mut view = ViewState::default();
    let snapshot = serde_json::from_value(serde_json::json!({
        "mock": true, "conflicts": [], "advanced": { "logo_light": false }
    }))
    .unwrap();
    view.update(&window, snapshot);
    assert!(device.get_keyboard_visible());
    assert_eq!(device.get_keyboard(), 0);
    ElementHandle::find_by_accessible_label(&window, "键盘与外设")
        .next()
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(device.get_page(), Page::Keyboard);
    let clicked = Rc::new(Cell::new(false));
    let recorded = clicked.clone();
    device.on_set_logo(move |on| recorded.set(on));
    ElementHandle::find_by_accessible_label(&window, "A 面 Logo 灯")
        .find(|el| el.accessible_role() == Some(AccessibleRole::Switch))
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(clicked.get());
}

#[test]
fn gpu_controls_respect_monitor_connection_and_hybrid_capabilities() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    let device = window.global::<Device>();
    let mut view = ViewState::default();
    let mut snapshot: legion_common::Snapshot = serde_json::from_value(serde_json::json!({
        "mock": true, "advanced": {
            "graphics": "hybrid", "graphics_modes": ["hybrid", "hybrid_auto"],
            "gpu_restart_supported": true, "hdr": false,
            "discrete_gpu": { "state": "monitor_connected", "processes": [{"name":"dwm.exe","pid":20}] }
        }
    })).unwrap();
    view.update(&window, snapshot.clone());
    device.set_page(Page::Gpu);
    assert!(
        ElementHandle::find_by_accessible_label(&window, "独显状态")
            .next()
            .is_none()
    );
    assert_eq!(device.get_graphics_modes().row_count(), 2);
    assert!(device.get_hdr_supported());
    assert!(!device.get_overdrive_supported());
    assert_eq!(device.get_gpu_processes().row_count(), 1);
    assert!(!device.get_gpu_can_restart());
    snapshot.advanced.discrete_gpu.as_mut().unwrap().state =
        legion_common::GpuRuntimeState::Inactive;
    view.update(&window, snapshot.clone());
    assert!(device.get_gpu_can_restart());
    snapshot.advanced.graphics_requires_reboot = true;
    view.update(&window, snapshot);
    assert!(!device.get_gpu_can_restart());
}

#[test]
fn peripheral_locks_keep_keyboard_page_visible_and_wait_for_device_readback() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 700));
    window.show().unwrap();
    let device = window.global::<Device>();
    let mut view = ViewState::default();
    let mut snapshot: legion_common::Snapshot = serde_json::from_value(serde_json::json!({
        "mock": true, "conflicts": [], "advanced": { "win_key_lock": false }
    }))
    .unwrap();
    view.update(&window, snapshot.clone());
    assert!(device.get_keyboard_visible());
    assert_eq!(device.get_keyboard(), 0);
    ElementHandle::find_by_accessible_label(&window, "键盘与外设")
        .next()
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(device.get_page(), Page::Keyboard);
    assert!(
        ElementHandle::find_by_accessible_label(&window, "Fn 锁")
            .next()
            .is_none()
    );
    assert!(
        ElementHandle::find_by_accessible_label(&window, "触控板锁")
            .next()
            .is_none()
    );
    let requested = Rc::new(Cell::new(None));
    let recorded = requested.clone();
    device.on_set_win_key_lock(move |value| recorded.set(Some(value)));
    let toggle = ElementHandle::find_by_accessible_label(&window, "Win 键锁")
        .find(|el| el.accessible_role() == Some(AccessibleRole::Switch))
        .unwrap();
    device.set_busy(true);
    toggle.mock_single_click(PointerEventButton::Left);
    assert_eq!(requested.get(), None);
    device.set_busy(false);
    toggle.mock_single_click(PointerEventButton::Left);
    assert_eq!(requested.get(), Some(true));
    assert_eq!(device.get_win_key_lock(), 0);
    snapshot.advanced.win_key_lock = Some(true);
    view.update(&window, snapshot.clone());
    assert_eq!(device.get_win_key_lock(), 1);
    assert_eq!(toggle.accessible_checked(), Some(true));
    snapshot.advanced.win_key_lock = None;
    view.update(&window, snapshot);
    assert!(!device.get_keyboard_visible());
    assert_ne!(device.get_page(), Page::Keyboard);
}

#[test]
fn host_settings_keep_official_fn_read_only_even_if_a_record_is_received() {
    use legion_common::{ConflictSuite, ConflictSuiteStatus, Extensions, HostSettings};
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    let device = window.global::<Device>();
    let mut view = ViewState::default();
    let mut snapshot: legion_common::Snapshot =
        serde_json::from_str(r#"{"mock":true,"performance_modes":[]}"#).unwrap();
    view.update(&window, snapshot.clone());
    assert!(!device.get_host_supported());
    snapshot.extensions = Some(Extensions {
        host_settings: Some(HostSettings {
            lenovo_startup: None,
            conflict_suites: vec![
                ConflictSuiteStatus {
                    suite: ConflictSuite::Vantage,
                    display_name: ConflictSuite::Vantage.display_name().into(),
                    installed: true,
                    active: true,
                    running_services: vec![],
                    running_processes: vec!["lenovovantage.exe".into()],
                    paused_services: vec![],
                },
                ConflictSuiteStatus {
                    suite: ConflictSuite::LegionSpace,
                    display_name: ConflictSuite::LegionSpace.display_name().into(),
                    installed: false,
                    active: false,
                    running_services: vec![],
                    running_processes: vec![],
                    paused_services: vec![],
                },
                ConflictSuiteStatus {
                    suite: ConflictSuite::FnKeys,
                    display_name: ConflictSuite::FnKeys.display_name().into(),
                    installed: true,
                    active: true,
                    running_services: vec!["active".into()],
                    running_processes: vec![],
                    paused_services: vec![],
                },
            ],
            agent_autostart: Some(false),
            agent_autostart_blocker: None,
            tray_available: true,
        }),
        ..Default::default()
    });
    view.update(&window, snapshot);
    assert!(device.get_host_supported());
    let rows = device.get_conflict_suites();
    assert_eq!(rows.row_count(), 2);
    assert!(rows.row_data(0).unwrap().can_stop);
    assert!(!rows.row_data(1).unwrap().can_stop);
    assert!(device.get_can_stop_all_conflicts());
    assert_eq!(device.get_agent_autostart(), 0);
}

#[test]
fn lenovo_startup_restore_is_offered_only_for_items_we_paused() {
    use legion_common::{Extensions, HostSettings, LenovoStartupItem};
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    let device = window.global::<Device>();
    let mut view = ViewState::default();
    let mut snapshot: legion_common::Snapshot =
        serde_json::from_str(r#"{"mock":true,"performance_modes":[]}"#).unwrap();
    let item = LenovoStartupItem {
        label: "测试启动项".into(),
        enabled: false,
        paused_by_us: false,
    };
    snapshot.extensions = Some(Extensions {
        host_settings: Some(HostSettings {
            lenovo_startup: Some(vec![item.clone()]),
            ..Default::default()
        }),
        ..Default::default()
    });
    view.update(&window, snapshot.clone());
    assert!(device.get_lenovo_startup_known());
    assert!(!device.get_lenovo_startup_can_pause());
    assert!(!device.get_lenovo_startup_can_resume());
    snapshot
        .extensions
        .as_mut()
        .unwrap()
        .host_settings
        .as_mut()
        .unwrap()
        .lenovo_startup = Some(vec![LenovoStartupItem {
        paused_by_us: true,
        ..item
    }]);
    view.update(&window, snapshot);
    assert!(device.get_lenovo_startup_can_resume());
}

#[test]
fn agent_autostart_blocker_disables_only_enabling_autostart() {
    use legion_common::{AgentAutostartBlocker, Extensions, HostSettings};
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    let device = window.global::<Device>();
    let mut view = ViewState::default();
    let mut snapshot: legion_common::Snapshot =
        serde_json::from_str(r#"{"mock":true,"performance_modes":[]}"#).unwrap();
    let mut settings = HostSettings {
        agent_autostart: Some(false),
        ..Default::default()
    };
    let mut update = |settings: &HostSettings| {
        snapshot.extensions = Some(Extensions {
            host_settings: Some(settings.clone()),
            ..Default::default()
        });
        view.update(&window, snapshot.clone());
    };
    update(&settings);
    assert!(device.get_agent_autostart_can_toggle()); // Legacy Agent sent no blocker.
    settings.agent_autostart_blocker = Some(AgentAutostartBlocker::NotInstalled);
    update(&settings);
    assert!(!device.get_agent_autostart_can_toggle());
    assert!(
        device
            .get_agent_autostart_blocker()
            .contains("Program Files")
    );
    settings.agent_autostart = Some(true);
    update(&settings);
    assert!(device.get_agent_autostart_can_toggle()); // An existing task can still be removed.
    settings.agent_autostart = None;
    update(&settings);
    assert!(!device.get_agent_autostart_can_toggle());
}

#[test]
fn conflict_banner_offers_jump_to_settings_page() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 700));
    window.show().unwrap();
    let device = window.global::<Device>();
    let mut view = ViewState::default();
    let snapshot: legion_common::Snapshot = serde_json::from_value(serde_json::json!({
        "mock": false,
        "conflicts": ["LenovoLightingService"]
    }))
    .unwrap();
    view.update(&window, snapshot);
    assert!(device.get_conflict_warning());
    assert_eq!(device.get_page(), Page::Dashboard);
    ElementHandle::find_by_accessible_label(&window, "去关闭")
        .find(|el| el.size().width > 0.0)
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(device.get_page(), Page::Settings);
}
