use std::cell::{Cell, RefCell};
use std::rc::Rc;

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use legion_hal::{Hardware, MockHardware};
use slint::{
    ComponentHandle, LogicalPosition, Model, PhysicalSize,
    platform::{Key, PointerEventButton, WindowEvent},
};

use crate::{AppWindow, Device, Page, ReleaseAction, Theme, bindings::ViewState};

#[test]
fn update_badge_and_dialog_keep_navigation_and_installation_separate() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(720, 530));
    window.show().unwrap();
    let device = window.global::<Device>();
    device.set_page(Page::Battery);
    device.set_app_version("0.1.2".into());
    device.set_release_version("0.2.0".into());
    device.set_release_notes_available(true);
    device.set_release_summary("本次更新摘要".into());
    device.set_release_highlights(crate::bindings::model(["改进启动速度".into()]));

    let actions = Rc::new(RefCell::new(Vec::new()));
    let recorded = actions.clone();
    let weak = window.as_weak();
    device.on_release_action(move |action| {
        recorded.borrow_mut().push(action);
        let window = weak.upgrade().unwrap();
        let device = window.global::<Device>();
        match action {
            ReleaseAction::OpenDialog => device.set_release_dialog_open(true),
            ReleaseAction::CloseDialog | ReleaseAction::Dismiss | ReleaseAction::Skip => {
                device.set_release_dialog_open(false);
            }
            _ => {}
        }
    });
    let find = |label| ElementHandle::find_by_accessible_label(&window, label);
    let button = |label| {
        find(label).find(|element| {
            element.accessible_role() == Some(AccessibleRole::Button) && element.size().width > 0.0
        })
    };
    let click = |label| {
        button(label)
            .expect(label)
            .mock_single_click(PointerEventButton::Left)
    };
    let escape = || {
        window.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        window.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Escape.into(),
        });
    };
    let click_shade = || {
        let position = LogicalPosition::new(5.0, 5.0);
        let button = PointerEventButton::Left;
        window
            .window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        window
            .window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    let badge = "发现新版本 v0.2.0";

    assert!(button(badge).is_none());
    assert!(find("发现更新").next().is_none());
    assert!(find("NEW").next().is_none());
    device.set_release_badge_visible(true);
    let badge_row = button(badge).expect(badge);
    let settings_row = button("设置").expect("设置");
    let collapse_row = button("收起侧栏").expect("收起侧栏");
    assert!(settings_row.absolute_position().y < badge_row.absolute_position().y);
    assert!(badge_row.absolute_position().y < collapse_row.absolute_position().y);
    let update_label = find("发现更新").next().expect("发现更新");
    let new_label = find("NEW").next().expect("NEW");
    assert!(update_label.absolute_position().x < new_label.absolute_position().x);
    assert_eq!(find(badge).count(), 1);
    click("收起侧栏");
    assert!(find("发现更新").next().is_none());
    assert!(find("NEW").next().is_none());
    click(badge);

    assert!(device.get_release_dialog_open());
    assert_eq!(device.get_page(), Page::Battery);
    assert!(find("本次更新摘要").next().is_some());
    assert!(find("改进启动速度").next().is_some());
    assert!(button("查看完整说明").is_some());
    assert!(button("暂不更新").is_some());
    assert!(button("下载更新").is_some());
    assert!(button("安装更新").is_none());
    click("下载更新");
    assert_eq!(
        actions.borrow().as_slice(),
        [ReleaseAction::OpenDialog, ReleaseAction::Download]
    );

    device.set_release_busy(true);
    device.set_release_downloading(true);
    assert!(button("取消下载").is_some());
    assert!(button("下载更新").is_none());
    assert!(button("安装更新").is_none());
    click("取消下载");
    assert_eq!(actions.borrow().last(), Some(&ReleaseAction::Cancel));
    escape();
    click_shade();
    assert!(device.get_release_dialog_open());
    assert_eq!(actions.borrow().last(), Some(&ReleaseAction::Cancel));

    device.set_release_prepared(true);
    device.set_release_downloading(false);
    device.set_release_busy(false);
    assert!(button("取消下载").is_none());
    assert!(button("稍后安装").is_some());
    assert!(button("安装更新").is_some());
    assert!(!actions.borrow().contains(&ReleaseAction::Install));
    click("稍后安装");
    assert!(!device.get_release_dialog_open());
    assert_eq!(actions.borrow().last(), Some(&ReleaseAction::CloseDialog));

    click(badge);
    escape();
    assert!(!device.get_release_dialog_open());
    click(badge);
    click_shade();
    assert!(!device.get_release_dialog_open());

    click(badge);
    click("安装更新");
    assert_eq!(actions.borrow().last(), Some(&ReleaseAction::Install));
    device.set_release_prepared(false);
    click("暂不更新");
    assert!(!device.get_release_dialog_open());
    assert_eq!(actions.borrow().last(), Some(&ReleaseAction::Dismiss));
    click(badge);
    click("跳过此版本");
    assert!(!device.get_release_dialog_open());
    assert_eq!(actions.borrow().last(), Some(&ReleaseAction::Skip));
    assert_eq!(device.get_page(), Page::Battery);
}

#[test]
fn performance_page_exposes_mock_overclock_tabs_and_renamed_sidebar() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 900));
    window.show().unwrap();
    let device = window.global::<Device>();
    let mut state = ViewState::default();
    state.update(&window, MockHardware::default().snapshot());
    assert!(device.get_performance_visible());
    assert_eq!(device.get_cpu_oc_items().row_count(), 3);
    assert_eq!(device.get_gpu_core_offset_min(), -200);
    assert!(
        ElementHandle::find_by_accessible_label(&window, "性能调优")
            .next()
            .is_some()
    );
    device.set_page(Page::Performance);
    device.set_performance_tab(1);
    assert!(
        ElementHandle::find_by_accessible_label(&window, "CPU 超频")
            .next()
            .is_some()
    );
    ElementHandle::find_by_accessible_label(&window, "GPU 超频")
        .next()
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(device.get_performance_tab(), 2);
    for label in ["启用 GPU 超频", "核心频率偏移", "显存频率偏移"] {
        assert!(
            ElementHandle::find_by_accessible_label(&window, label)
                .next()
                .is_some(),
            "{label}"
        );
    }
}

#[test]
fn cpu_oc_read_only_tab_shows_signed_firmware_ranges_without_writes() {
    use legion_common::{CpuOcFirmware, CpuOcFirmwareRow};
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 900));
    window.show().unwrap();
    let device = window.global::<Device>();
    let mut view = ViewState::default();
    let mut snapshot = MockHardware::default().snapshot();
    let cpu = snapshot.advanced.cpu_oc.as_mut().unwrap();
    cpu.params.clear();
    cpu.bios_oc_enabled = false;
    cpu.firmware_open = Some(false);
    cpu.effective = None;
    cpu.warning = Some("BIOS 和 CPU 超频支持标志均为 0，固件未开放写入。".into());
    cpu.firmware = Some(CpuOcFirmware {
        has_setter: true,
        bios_support: Some(0),
        cpu_support: Some(0),
        rows: [
            (0x414d4401, 1.0f32, 10.0f32, 7.0f32),
            (0x414d4402, 0.0, 200.0, 200.0),
            (0x414d4403, -5.0, 5.0, 0.0),
        ]
        .into_iter()
        .map(|(tune_id, min, max, default)| CpuOcFirmwareRow {
            active: true,
            cpu_type: 1,
            tune_id,
            min_value: min.to_bits(),
            max_value: max.to_bits(),
            default_value: default.to_bits(),
            oc_value: default.to_bits(),
            interval: 200,
            scale_value: 1.0f32.to_bits(),
            ..Default::default()
        })
        .collect(),
        ..Default::default()
    });
    view.update(&window, snapshot.clone());
    device.set_page(Page::Performance);
    let find = |label: &str| {
        ElementHandle::find_by_accessible_label(&window, label)
            .next()
            .unwrap()
    };
    find("CPU 超频").mock_single_click(PointerEventButton::Left);
    assert_eq!(device.get_performance_tab(), 1);
    find("只读");
    find("硬件 支持    当前模式固件 未开放    实际状态 待确认");
    find("最大加速频率偏移");
    find("全核 Curve Optimizer");
    assert_eq!(device.get_cpu_oc_items().row_count(), 0);
    let ranges = device.get_cpu_oc_ranges();
    assert_eq!(ranges.row_count(), 3);
    for (index, expected) in ["1 至 10 x", "0 至 200 MHz", "-5 至 5 档"]
        .iter()
        .enumerate()
    {
        assert!(ranges.row_data(index).unwrap().value.contains(*expected));
    }
    device.on_set_cpu_oc(|_| panic!("read-only toggle"));
    device.on_apply_cpu_oc_defaults(|| panic!("read-only preset"));
    device.on_reset_cpu_oc(|| panic!("read-only reset"));
    ElementHandle::find_by_accessible_label(&window, "启用 CPU 超频")
        .find(|el| el.accessible_role() == Some(AccessibleRole::Switch))
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    find("应用官方默认").mock_single_click(PointerEventButton::Left);
    find("恢复出厂默认").mock_single_click(PointerEventButton::Left);
    assert!(
        ElementHandle::find_by_accessible_label(&window, "确认恢复出厂默认")
            .next()
            .is_none()
    );
    let cpu = snapshot.advanced.cpu_oc.as_mut().unwrap();
    cpu.firmware.as_mut().unwrap().rows[2].min_value = f32::NAN.to_bits();
    view.update(&window, snapshot.clone());
    assert!(ranges.row_data(2).unwrap().value.contains("原始范围"));
    snapshot.advanced.cpu_oc = None;
    view.update(&window, snapshot);
    assert_eq!(device.get_performance_tab(), 0);
    assert_eq!(device.get_cpu_oc_ranges().row_count(), 0);
}

#[test]
fn cpu_oc_gates_disable_writes_and_reset_requires_confirmation() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 1000));
    window.show().unwrap();
    let device = window.global::<Device>();
    let mut view = ViewState::default();
    let mut snapshot = MockHardware::default().snapshot();
    snapshot.performance_mode = Some(legion_common::PerformanceMode::Performance);
    let cpu = snapshot.advanced.cpu_oc.as_mut().unwrap();
    cpu.mode_allowed = true;
    cpu.enabled = true;
    view.update(&window, snapshot.clone());
    device.set_page(Page::Performance);
    device.set_performance_tab(1);
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    device.on_reset_cpu_oc(move || count.set(count.get() + 1));
    let click = |label: &str| {
        ElementHandle::find_by_accessible_label(&window, label)
            .next()
            .unwrap()
            .mock_single_click(PointerEventButton::Left);
    };
    for (bios, ac, mode) in [
        (false, true, true),
        (true, false, true),
        (true, true, false),
    ] {
        let mut blocked = snapshot.clone();
        let cpu = blocked.advanced.cpu_oc.as_mut().unwrap();
        cpu.bios_oc_enabled = bios;
        cpu.ac_fit = ac;
        cpu.mode_allowed = mode;
        view.update(&window, blocked);
        assert!(device.get_cpu_oc_supported() && !device.get_cpu_oc_warning().is_empty());
        click("恢复出厂默认");
        assert!(
            ElementHandle::find_by_accessible_label(&window, "确认恢复出厂默认")
                .next()
                .is_none()
        );
    }
    view.update(&window, snapshot);
    click("恢复出厂默认");
    click("取消");
    click("恢复出厂默认");
    assert_eq!(calls.get(), 0);
    click("确认恢复出厂默认");
    assert_eq!(calls.get(), 1);
}

#[test]
fn gpu_oc_switch_uses_driver_readback_without_claiming_external_offsets() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 900));
    window.show().unwrap();
    let device = window.global::<Device>();
    let mut view = ViewState::default();
    let mut snapshot = MockHardware::default().snapshot();
    let gpu = snapshot.advanced.gpu_oc.as_mut().unwrap();
    gpu.firmware_value = Some(16);
    gpu.record_offsets([150, 200]);
    view.update(&window, snapshot.clone());
    device.set_page(Page::Performance);
    device.set_performance_tab(2);
    assert!(device.get_gpu_oc_enabled() && device.get_gpu_oc_confirmed());
    assert!(device.get_gpu_oc_detail().contains("驱动仍有偏移"));
    let clicks = Rc::new(Cell::new(None));
    let sent = clicks.clone();
    device.on_set_gpu_oc(move |v| sent.set(Some(v)));
    let toggle = || {
        let controls: Vec<_> = ElementHandle::find_by_accessible_label(&window, "启用 GPU 超频")
            .filter(|el| el.accessible_role() == Some(AccessibleRole::Switch))
            .collect();
        assert_eq!(controls.len(), 1);
        controls[0].mock_single_click(PointerEventButton::Left);
    };
    toggle();
    assert_eq!(clicks.take(), Some(false));
    let gpu = snapshot.advanced.gpu_oc.as_mut().unwrap();
    gpu.firmware_value = Some(17);
    gpu.enabled = true;
    gpu.record_offsets([0, 0]);
    view.update(&window, snapshot.clone());
    assert!(!device.get_gpu_oc_enabled() && device.get_gpu_oc_confirmed());
    assert!(device.get_gpu_oc_detail().contains("偏移为零"));
    snapshot
        .advanced
        .gpu_oc
        .as_mut()
        .unwrap()
        .invalidate_offsets();
    view.update(&window, snapshot);
    assert!(device.get_gpu_oc_enabled() && !device.get_gpu_oc_confirmed());
    toggle();
    assert_eq!(clicks.get(), None);
}

#[test]
fn gpu_oc_tab_without_cpu_checks_power_and_falls_back_when_removed() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 900));
    window.show().unwrap();
    let device = window.global::<Device>();
    let mut view = ViewState::default();
    let mut snapshot = MockHardware::default().snapshot();
    snapshot.advanced.cpu_oc = None;
    view.update(&window, snapshot.clone());
    device.set_page(Page::Performance);
    ElementHandle::find_by_accessible_label(&window, "GPU 超频")
        .next()
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(device.get_performance_tab(), 2);
    let clicks = Rc::new(Cell::new(0));
    let count = clicks.clone();
    device.on_set_gpu_oc(move |_| count.set(count.get() + 1));
    let toggle = || {
        ElementHandle::find_by_accessible_label(&window, "启用 GPU 超频")
            .find(|el| el.accessible_role() == Some(AccessibleRole::Switch))
            .unwrap()
            .mock_single_click(PointerEventButton::Left)
    };
    toggle();
    assert_eq!(clicks.get(), 1);
    for (ac, asleep) in [(false, false), (true, true)] {
        let gpu = snapshot.advanced.gpu_oc.as_mut().unwrap();
        gpu.ac_fit = ac;
        gpu.asleep = asleep;
        view.update(&window, snapshot.clone());
        toggle();
        assert_eq!(clicks.get(), 1);
    }
    snapshot.advanced.gpu_oc = None;
    view.update(&window, snapshot);
    assert_eq!(device.get_performance_tab(), 0);
}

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
    let settings_btn = ElementHandle::find_by_accessible_label(&window, "设置")
        .find(|element| element.size().width > 0.0)
        .expect("设置");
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
            "cpu_mhz": 4825,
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
    let cpu = device.get_cpu_metric();
    let frequency = cpu.rows.iter().find(|row| row.label == "实时频率").unwrap();
    assert_eq!(frequency.value, "4825 MHz");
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
fn plugins_page_stays_focused_and_bios_quirks_live_in_settings() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 1200));
    window.show().unwrap();
    let device = window.global::<Device>();
    device.set_quirks(crate::bindings::model(["quirk: demo-bios-rule".into()]));
    device.set_page(Page::Plugins);
    let find = |label| ElementHandle::find_by_accessible_label(&window, label).next();
    assert!(find("运行日志").is_none());
    assert!(find("插件运行日志").is_none());
    assert!(find("生效的 BIOS 规则").is_none());
    // No plugins yet: the page opens on the market tab.
    assert!(find("刷新目录").is_some());
    assert!(find("重新读取").is_none());
    let tab = |label| {
        ElementHandle::find_by_accessible_label(&window, label)
            .find(|el| el.accessible_role() == Some(AccessibleRole::Tab))
            .unwrap()
    };
    tab("已安装").mock_single_click(PointerEventButton::Left);
    assert!(find("重新读取").is_some());
    assert!(find("刷新目录").is_none());
    tab("本地插件").mock_single_click(PointerEventButton::Left);
    assert!(find("导入本地插件").is_some());
    assert!(find("允许本地未签名插件").is_some());

    device.set_page(Page::Settings);
    assert!(find("生效的 BIOS 规则").is_some());
    // Rules stay folded behind a one-line summary until expanded.
    assert!(find("1 条规则生效").is_some());
    assert!(find("quirk: demo-bios-rule").is_none());
    find("详情 生效的 BIOS 规则")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(find("quirk: demo-bios-rule").is_some());
}

#[test]
fn settings_expands_running_lenovo_software_by_default() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 1400));
    window.show().unwrap();
    let device = window.global::<Device>();
    device.set_connected(true);
    device.set_host_supported(true);
    device.set_conflict_suites(crate::bindings::model([crate::ConflictRow {
        id: 1,
        name: "Lenovo Vantage".into(),
        status: "运行中".into(),
        can_stop: true,
    }]));
    device.set_can_stop_all_conflicts(true);
    device.set_page(Page::Settings);
    let find = |label| ElementHandle::find_by_accessible_label(&window, label).next();
    // Coming from the dashboard's "去关闭" shows the running suite straight away.
    assert!(find("Lenovo Vantage").is_some());
    assert!(find("终止").is_some());
    find("详情 正在运行的官方软件")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(find("Lenovo Vantage").is_none());
}

#[test]
fn plugin_search_matches_case_insensitively() {
    use crate::release_controls::plugin_matches;
    assert!(plugin_matches("", "游戏库扫描"));
    assert!(plugin_matches("  ", "anything"));
    assert!(plugin_matches("steam", "从 Steam、Epic 读取"));
    assert!(plugin_matches("游戏", "游戏库扫描 game-library"));
    assert!(!plugin_matches("gog", "游戏库扫描 game-library"));
}

#[test]
fn plugin_market_auto_fetches_once_and_offers_retry_after_failure() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 1200));
    window.show().unwrap();
    let device = window.global::<Device>();
    let fetches = Rc::new(Cell::new(0));
    let counter = fetches.clone();
    device.on_release_action(move |action| {
        if action == ReleaseAction::Catalog {
            counter.set(counter.get() + 1);
        }
    });
    // No plugins installed: the market tab opens and fetches the catalog by itself.
    device.set_page(Page::Plugins);
    let find = |label| ElementHandle::find_by_accessible_label(&window, label).next();
    // Looking the page up instantiates it, which runs its `init`.
    assert!(find("刷新目录").is_some());
    assert_eq!(fetches.get(), 1);

    let tab = |label| {
        ElementHandle::find_by_accessible_label(&window, label)
            .find(|el| el.accessible_role() == Some(AccessibleRole::Tab))
            .unwrap()
    };
    device.set_registry_catalog_error("插件目录的签名校验没通过。".into());
    device.set_registry_catalog_error_detail("release build has no valid public key".into());
    assert!(find("重试").is_some());
    // A failed fetch is not retried just by switching tabs.
    tab("已安装").mock_single_click(PointerEventButton::Left);
    tab("插件市场").mock_single_click(PointerEventButton::Left);
    assert_eq!(fetches.get(), 1);
    find("重试")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(fetches.get(), 2);
}

#[test]
fn plugins_page_opens_installed_tab_when_plugins_exist() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 1200));
    window.show().unwrap();
    let device = window.global::<Device>();
    device.set_connected(true);
    device.set_installed_plugins(crate::bindings::model([crate::InstalledPluginRow {
        id: "game-library".into(),
        name: "游戏库扫描".into(),
        version: "2.0.0".into(),
        kind: "game_discovery".into(),
        trust: "官方签名".into(),
        enabled: true,
        ..Default::default()
    }]));
    device.set_page(Page::Plugins);
    let find = |label| ElementHandle::find_by_accessible_label(&window, label).next();
    assert!(find("启用游戏库扫描").is_some());
    assert!(find("重新读取").is_some());
    assert!(find("刷新目录").is_none());
}

fn plugin_update_window() -> AppWindow {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(720, 1080));
    window.show().unwrap();
    window.global::<Device>().set_connected(true);
    window
}

fn update_control(window: &AppWindow, label: &str, role: AccessibleRole) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(window, label)
        .find(|element| element.accessible_role() == Some(role) && element.size().width > 0.0)
}

fn click_update_button(window: &AppWindow, label: &str) {
    let button = update_control(window, label, AccessibleRole::Button).expect(label);
    assert!(
        button.absolute_position().x + button.size().width <= 720.0,
        "{label} extends past the window edge"
    );
    button.mock_single_click(PointerEventButton::Left);
}

#[test]
fn plugin_sidebar_reminder_switches_between_count_dot_and_tooltip() {
    let window = plugin_update_window();
    let device = window.global::<Device>();
    device.set_release_version("20.0.0".into());
    device.set_release_badge_visible(true);
    let opened = Rc::new(Cell::new(false));
    let result = opened.clone();
    device.on_release_action(move |action| result.set(action == ReleaseAction::OpenDialog));
    let find = |label| ElementHandle::find_by_accessible_label(&window, label).next();
    let nav = || update_control(&window, "插件与扩展", AccessibleRole::Button).unwrap();

    device.set_plugin_update_count(3);
    let count = find("3").unwrap();
    let nav_position = nav().absolute_position();
    assert!(count.absolute_position().x > nav_position.x + nav().size().width / 2.0);
    assert!(count.absolute_position().y >= nav_position.y);
    assert!(
        count.absolute_position().y + count.size().height <= nav_position.y + nav().size().height
    );
    assert!(find("NEW").is_some());
    device.set_plugin_update_count(120);
    assert!(find("3").is_none());
    assert!(find("99+").is_some());

    click_update_button(&window, "收起侧栏");
    assert!(find("99+").is_none());
    assert!(find("NEW").is_none());
    assert_eq!(find("120 个可更新").unwrap().size().width, 7.0);
    let pos = nav().absolute_position();
    window.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(pos.x + 18.0, pos.y + 18.0),
    });
    assert!(find("插件与扩展（120 个可更新）").is_some());

    device.set_plugin_update_count(0);
    assert!(find("120 个可更新").is_none());
    assert!(find("插件与扩展（120 个可更新）").is_none());
    assert!(
        ElementHandle::find_by_accessible_label(&window, "插件与扩展")
            .any(|element| element.absolute_position().x >= 59.0)
    );
    click_update_button(&window, "发现新版本 v20.0.0");
    assert!(opened.get());
    assert_eq!(device.get_page(), Page::Dashboard);
    click_update_button(&window, "插件与扩展");
    assert_eq!(device.get_page(), Page::Plugins);
}

#[test]
fn installed_tab_badge_and_batch_banner_follow_updates_and_keep_actions_available() {
    let window = plugin_update_window();
    let device = window.global::<Device>();
    device.set_installed_plugins(crate::bindings::model([crate::InstalledPluginRow {
        id: "example".into(),
        name: "测试插件".into(),
        ..Default::default()
    }]));
    device.set_plugins_configured(true);
    device.set_page(Page::Plugins);
    let find = |label| ElementHandle::find_by_accessible_label(&window, label).next();
    let tab = |label| update_control(&window, label, AccessibleRole::Tab).unwrap();
    let tab_has_count = |label, count| {
        let tab = tab(label);
        let left = tab.absolute_position().x;
        ElementHandle::find_by_accessible_label(&window, count).any(|element| {
            let position = element.absolute_position();
            position.x >= left
                && position.x < left + tab.size().width
                && position.y >= tab.absolute_position().y
                && position.y < tab.absolute_position().y + tab.size().height
        })
    };
    let actions = Rc::new(RefCell::new(Vec::new()));
    let sink = actions.clone();
    device.on_plugin_check_updates(move || sink.borrow_mut().push("check"));
    let sink = actions.clone();
    device.on_plugin_update_all(move || sink.borrow_mut().push("all"));
    let sink = actions.clone();
    device.on_plugin_update_dismiss_banner(move || sink.borrow_mut().push("dismiss"));
    let sink = actions.clone();
    device.on_plugin_update_cancel_all(move || sink.borrow_mut().push("cancel"));
    let sink = actions.clone();
    device.on_plugin_update_retry_failed(move || sink.borrow_mut().push("retry"));
    let sink = actions.clone();
    device.on_plugin_update_clear_summary(move || sink.borrow_mut().push("close"));

    assert!(tab_has_count("已安装", "1"));
    assert!(find("热重载").is_some());
    assert!(find("重新读取").is_some());
    click_update_button(&window, "检查插件更新");
    device.set_registry_busy(true);
    assert_eq!(
        update_control(&window, "检查插件更新", AccessibleRole::Button)
            .unwrap()
            .accessible_enabled(),
        Some(false)
    );
    device.set_registry_busy(false);

    device.set_plugin_update_count(7);
    device.set_plugin_update_available_count(7);
    device.set_plugin_update_reapproval_count(2);
    assert!(tab_has_count("已安装", "7"));
    assert!(!tab_has_count("插件市场", "7"));
    assert!(find("有 7 个插件可更新，其中 2 个需确认权限").is_some());
    click_update_button(&window, "全部更新");
    device.set_plugin_update_reapproval_count(7);
    assert!(find("全部更新").is_none());
    click_update_button(&window, "暂忽略");
    device.set_plugin_update_banner_dismissed(true);
    device.set_plugin_update_count(0);
    assert!(tab_has_count("已安装", "1"));
    assert!(find("暂忽略").is_none());

    device.set_plugin_batch_running(true);
    device.set_plugin_batch_total(5);
    device.set_plugin_batch_done(2);
    assert!(find("正在更新插件（2 / 5）…").is_some());
    let progress = update_control(
        &window,
        "批量插件更新进度",
        AccessibleRole::ProgressIndicator,
    )
    .unwrap();
    assert_eq!(progress.accessible_value().unwrap(), "40");
    click_update_button(&window, "取消剩余");
    device.set_plugin_batch_paused_game(true);
    assert!(find("正在更新插件（2 / 5）…").is_none());
    assert!(find("游戏运行中，待退出游戏后可继续更新").is_some());
    click_update_button(&window, "取消剩余");

    device.set_plugin_batch_paused_game(false);
    device.set_plugin_batch_running(false);
    device.set_plugin_batch_failed(1);
    device.set_plugin_batch_summary("已更新 4 个，1 个失败".into());
    assert!(find("已更新 4 个，1 个失败").is_some());
    click_update_button(&window, "重试失败项");
    click_update_button(&window, "关闭");
    device.set_plugin_batch_failed(0);
    device.set_plugin_batch_summary("已更新 5 个插件".into());
    assert!(find("重试失败项").is_none());
    assert!(find("关闭").is_some());
    assert_eq!(
        *actions.borrow(),
        [
            "check", "all", "dismiss", "cancel", "cancel", "retry", "close"
        ]
    );
}

#[test]
fn plugin_updates_keep_other_installed_and_market_rows_interactive() {
    let window = plugin_update_window();
    let device = window.global::<Device>();
    device.set_installed_plugins(crate::bindings::model([
        crate::InstalledPluginRow {
            id: "alpha".into(),
            name: "插件 A".into(),
            enabled: true,
            busy: true,
            update_state: "downloading".into(),
            update_progress: 0.35,
            update_progress_text: "35%".into(),
            ..Default::default()
        },
        crate::InstalledPluginRow {
            id: "beta".into(),
            name: "插件 B".into(),
            enabled: true,
            ..Default::default()
        },
    ]));
    device.set_page(Page::Plugins);
    let toggles = Rc::new(RefCell::new(Vec::new()));
    let sink = toggles.clone();
    device.on_installed_plugin_toggle(move |id, enabled| {
        sink.borrow_mut().push((id.to_string(), enabled));
    });
    let cancelled = Rc::new(RefCell::new(Vec::new()));
    let sink = cancelled.clone();
    device.on_plugin_update_cancel(move |id| sink.borrow_mut().push(id.to_string()));

    let toggle = |label| update_control(&window, label, AccessibleRole::Switch).unwrap();
    assert!(!device.get_registry_busy());
    assert_eq!(toggle("启用插件 A").accessible_enabled(), Some(false));
    toggle("启用插件 A").mock_single_click(PointerEventButton::Left);
    assert!(toggles.borrow().is_empty());
    assert_eq!(toggle("启用插件 B").accessible_enabled(), Some(true));
    toggle("启用插件 B").mock_single_click(PointerEventButton::Left);
    assert_eq!(*toggles.borrow(), [("beta".to_string(), false)]);
    let progress =
        update_control(&window, "插件 A更新进度", AccessibleRole::ProgressIndicator).unwrap();
    assert_eq!(progress.accessible_value().unwrap(), "35");
    click_update_button(&window, "取消");
    assert_eq!(*cancelled.borrow(), ["alpha"]);
    assert!(!device.get_registry_busy());

    device.set_registry_busy(true);
    assert_eq!(toggle("启用插件 B").accessible_enabled(), Some(true));
    device.set_registry_items(crate::bindings::model([
        crate::RegistryRow {
            id: "alpha".into(),
            name: "插件 A".into(),
            version: "2.0.0".into(),
            installed_version: "1.0.0".into(),
            busy: true,
            ..Default::default()
        },
        crate::RegistryRow {
            id: "new".into(),
            name: "新插件".into(),
            version: "1.0.0".into(),
            ..Default::default()
        },
    ]));
    let downloads = Rc::new(RefCell::new(Vec::new()));
    let sink = downloads.clone();
    device.on_registry_download(move |id| sink.borrow_mut().push(id.to_string()));
    update_control(&window, "插件市场", AccessibleRole::Tab)
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(
        update_control(&window, "处理中…", AccessibleRole::Button)
            .unwrap()
            .accessible_enabled(),
        Some(false)
    );
    click_update_button(&window, "下载");
    assert_eq!(*downloads.borrow(), ["new"]);
}

#[test]
fn plugin_update_approval_skip_and_changelog_are_inline() {
    let window = plugin_update_window();
    let device = window.global::<Device>();
    let rows = Rc::new(slint::VecModel::from(vec![crate::InstalledPluginRow {
        id: "sample".into(),
        name: "示例插件".into(),
        version: "1.0.0".into(),
        update_version: "2.0.0".into(),
        update_summary: "新增快捷控制".into(),
        update_added_permissions: "读取设备状态、控制键盘灯".into(),
        update_requires_reapproval: true,
        update_changelog_url: "https://github.com/example/plugin/releases/tag/v2.0.0".into(),
        ..Default::default()
    }]));
    device.set_installed_plugins(slint::ModelRc::from(rows.clone()));
    device.set_page(Page::Plugins);
    device.set_plugin_update_count(1);
    let find = |label| ElementHandle::find_by_accessible_label(&window, label).next();
    let updates = Rc::new(RefCell::new(Vec::new()));
    let sink = updates.clone();
    device.on_plugin_update_one(move |id, approve| {
        sink.borrow_mut().push((id.to_string(), approve));
    });
    let skips = Rc::new(RefCell::new(Vec::new()));
    let sink = skips.clone();
    device.on_plugin_update_skip(move |id, version| {
        sink.borrow_mut()
            .push((id.to_string(), version.to_string()));
    });
    let changelog = Rc::new(RefCell::new(String::new()));
    let sink = changelog.clone();
    device.on_plugin_update_open_changelog(move |url| *sink.borrow_mut() = url.into());

    assert!(find("需重新授权").is_some());
    assert!(find("新增权限").is_none());
    click_update_button(&window, "查看并更新");
    assert!(updates.borrow().is_empty());
    assert!(find("v1.0.0 → v2.0.0").is_some());
    assert!(find("新增快捷控制").is_some());
    assert!(find("新增权限").is_some());
    assert!(find("读取设备状态、控制键盘灯").is_some());
    click_update_button(&window, "查看发行说明");
    assert_eq!(
        *changelog.borrow(),
        "https://github.com/example/plugin/releases/tag/v2.0.0"
    );
    click_update_button(&window, "同意变更并更新");
    assert_eq!(*updates.borrow(), [("sample".to_string(), true)]);
    click_update_button(&window, "跳过此版本");
    assert_eq!(
        *skips.borrow(),
        [("sample".to_string(), "2.0.0".to_string())]
    );

    let mut row = rows.row_data(0).unwrap();
    row.update_skipped = true;
    row.update_requires_reapproval = false;
    rows.set_row_data(0, row.clone());
    device.set_plugin_update_count(0);
    device.set_plugin_update_banner_dismissed(true);
    assert!(find("v1.0.0 → v2.0.0（已跳过提醒）").is_some());
    assert!(find("跳过此版本").is_none());
    assert!(find("新版本 2.0.0").is_some());
    click_update_button(&window, "立即更新");
    assert_eq!(
        updates.borrow().last(),
        Some(&("sample".to_string(), false))
    );
    row.update_skipped = false;
    row.update_version = "3.0.0".into();
    rows.set_row_data(0, row);
    device.set_plugin_update_banner_dismissed(false);
    device.set_plugin_update_count(1);
    assert!(find("v1.0.0 → v3.0.0").is_some());
    assert!(find("跳过此版本").is_some());
}

#[test]
fn failed_plugin_row_offers_rollback_to_previous_version() {
    let window = plugin_update_window();
    let device = window.global::<Device>();
    device.set_installed_plugins(crate::bindings::model([crate::InstalledPluginRow {
        id: "sample".into(),
        name: "示例插件".into(),
        version: "2.0.0".into(),
        enabled: false,
        error: "无法加载插件".into(),
        rollback_version: "1.0.0".into(),
        ..Default::default()
    }]));
    device.set_page(Page::Plugins);
    let rollback = Rc::new(RefCell::new(None));
    let sink = rollback.clone();
    device.on_plugin_rollback(move |id, version| {
        *sink.borrow_mut() = Some((id.to_string(), version.to_string()));
    });
    assert!(update_control(&window, "回退到 v1.0.0", AccessibleRole::Button).is_none());
    click_update_button(&window, "详情 示例插件");
    click_update_button(&window, "回退到 v1.0.0");
    assert_eq!(*rollback.borrow(), Some(("sample".into(), "1.0.0".into())));

    let toggled = Rc::new(Cell::new(false));
    let sink = toggled.clone();
    device.on_installed_plugin_toggle(move |_, _| sink.set(true));
    let toggle = update_control(&window, "启用示例插件", AccessibleRole::Switch).unwrap();
    assert_eq!(toggle.accessible_enabled(), Some(false));
    toggle.mock_single_click(PointerEventButton::Left);
    assert!(!toggled.get());
}

#[test]
fn settings_auto_update_switches_control_their_own_preferences() {
    let window = plugin_update_window();
    let device = window.global::<Device>();
    device.set_page(Page::Settings);
    device.set_auto_check_update(true);
    device.set_auto_check_plugin_update(false);
    let values = Rc::new(RefCell::new(Vec::new()));
    let sink = values.clone();
    let weak = window.as_weak();
    device.on_set_auto_check_update(move |enabled| {
        sink.borrow_mut().push(("app", enabled));
        weak.unwrap()
            .global::<Device>()
            .set_auto_check_update(enabled);
    });
    let sink = values.clone();
    let weak = window.as_weak();
    device.on_set_auto_check_plugin_update(move |enabled| {
        sink.borrow_mut().push(("plugin", enabled));
        weak.unwrap()
            .global::<Device>()
            .set_auto_check_plugin_update(enabled);
    });
    let app = update_control(&window, "启动时自动检查更新", AccessibleRole::Switch).unwrap();
    let plugin = update_control(&window, "自动检查插件更新", AccessibleRole::Switch).unwrap();
    assert_eq!(app.accessible_checked(), Some(true));
    assert_eq!(plugin.accessible_checked(), Some(false));
    app.mock_single_click(PointerEventButton::Left);
    assert!(!device.get_auto_check_update());
    assert!(!device.get_auto_check_plugin_update());
    plugin.mock_single_click(PointerEventButton::Left);
    assert!(!device.get_auto_check_update());
    assert!(device.get_auto_check_plugin_update());
    assert_eq!(*values.borrow(), [("app", false), ("plugin", true)]);
}

#[test]
fn active_plugin_view_keeps_new_version_pending_until_applied() {
    let window = plugin_update_window();
    let device = window.global::<Device>();
    device.set_active_plugin_id("sample".into());
    device.set_active_plugin_view(crate::PluginSectionItem {
        plugin_id: "sample".into(),
        ..Default::default()
    });
    device.set_page(Page::PluginView);
    let applied = Rc::new(RefCell::new(None));
    let sink = applied.clone();
    device.on_plugin_update_apply_now(move |id| *sink.borrow_mut() = Some(id.to_string()));
    assert!(update_control(&window, "立即应用", AccessibleRole::Button).is_none());
    device.set_plugin_view_pending_version("2.0.0".into());
    assert!(
        ElementHandle::find_by_accessible_label(
            &window,
            "新版本 v2.0.0 已就绪，切换页面后自动生效"
        )
        .next()
        .is_some()
    );
    click_update_button(&window, "立即应用");
    assert_eq!(applied.borrow().as_deref(), Some("sample"));
    device.set_plugin_view_pending_version("".into());
    assert!(update_control(&window, "立即应用", AccessibleRole::Button).is_none());
}

#[test]
fn discovery_plugin_slot_lives_in_game_scheduler_and_hides_when_disabled() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 2200));
    window.show().unwrap();
    let device = window.global::<Device>();
    device.set_connected(true);
    device.set_installed_plugins(crate::bindings::model([crate::InstalledPluginRow {
        id: "community-game-finder".into(),
        name: "社区游戏发现".into(),
        version: "1.2.0".into(),
        kind: "game_discovery".into(),
        trust: "社区审核签名".into(),
        permissions: "权限：只读访问已允许的游戏库".into(),
        consent_summary: "权限：只读访问已允许的游戏库".into(),
        slot_hint: "自动化调度 → 游戏自动调度（扫描并保存）".into(),
        enabled: true,
        has_action: true,
        action_label: "前往游戏调度".into(),
        sidebar_view_id: "".into(),
        error: "".into(),
        ..Default::default()
    }]));

    let find = |label| ElementHandle::find_by_accessible_label(&window, label).next();

    // PluginsPage manages lifecycle (enable/jump/uninstall), not scanner source controls.
    device.set_page(Page::Plugins);
    assert!(find("启用社区游戏发现").is_some());
    assert!(find("前往游戏调度").is_some());
    assert!(find("添加目录").is_none());
    // Details (and uninstall) stay folded until the row is expanded.
    assert!(find("卸载").is_none());
    find("详情 社区游戏发现")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(find("卸载").is_some());

    // Inline uninstall confirmation avoids blocking Win32 modal dialogs inside click handlers.
    let uninstalled = Rc::new(RefCell::new(String::new()));
    let captured = uninstalled.clone();
    device.on_registry_uninstall(move |id| *captured.borrow_mut() = id.to_string());
    find("卸载")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(find("确认卸载").is_some());
    assert!(find("取消").is_some());
    find("取消")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(find("确认卸载").is_none());
    assert!(uninstalled.borrow().is_empty());
    find("卸载")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    find("确认卸载")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(uninstalled.borrow().as_str(), "community-game-finder");

    // GameSchedulerPage retains only scan trigger + host-owned pending-directory approval queue,
    // reviewed in one in-app dialog instead of a system message box per directory.
    let submitted = Rc::new(Cell::new(0));
    let captured_submit = submitted.clone();
    device.on_library_grant_submit(move || captured_submit.set(captured_submit.get() + 1));
    device.set_library_pending(crate::bindings::model([crate::LibraryPath {
        plugin: "community-game-finder".into(),
        source: "gog".into(),
        label: "community-game-finder".into(),
        provider: "GOG Galaxy".into(),
        path: r"D:\Games\GOG".into(),
        choice: 1,
    }]));
    device.set_library_grant_approved(1);
    let mut live = device.get_game_live();
    live.supported = true;
    device.set_game_live(live);
    device.set_game_loaded(true);
    device.set_game_tab(true);
    device.set_overlay_detail(false);
    device.set_page(Page::Automation);

    assert!(find("扫描").is_some());
    assert!(find("官方扫描器").is_none());
    assert!(find("扫描来源设置").is_none());
    assert!(find("授权并扫描 (1)").is_none());
    find("查看并授权")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(device.get_library_grant_open());
    assert!(find(r"授权 D:\Games\GOG").is_some());
    find("授权并扫描 (1)")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(submitted.get(), 1);

    device.set_library_grant_open(false);
    device.set_library_pending(crate::bindings::model([]));
    assert!(find("扫描").is_some());
    assert!(find("查看并授权").is_none());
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
    window.window().set_size(PhysicalSize::new(1020, 2400));
    window.show().unwrap();
    let mut state = ViewState::default();
    let snapshot = serde_json::from_value(serde_json::json!({
        "mock": true, "conflicts": [], "advanced": { "custom_power": {
            "version": "v2", "active": true, "firmware_fans": [], "fan_full_speed": false,
            "fan_table": [1,2,3,4,5,6,10,10,10,10], "limits": [
                { "limit":"cpu_temp_limit", "watts":100, "min_watts":85, "max_watts":100, "step_watts":1, "default_watts":100 },
                { "limit":"gpu_boost", "watts":15, "min_watts":0, "max_watts":25, "step_watts":0, "default_watts":0, "steps":[0,5,15,25], "extreme_watts":15 }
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

    // Settings are grouped by 处理器 / 显卡 with unabbreviated names and help text.
    assert_eq!(device.get_cpu_power_limits().row_count(), 0);
    let cpu_temperature = device.get_cpu_thermal_limits().row_data(0).unwrap();
    assert_eq!(cpu_temperature.name, "温度上限");
    assert!(!cpu_temperature.help.is_empty());
    let gpu_boost = device.get_gpu_power_limits().row_data(0).unwrap();
    assert_eq!(gpu_boost.name, "动态加速功耗");
    assert!(gpu_boost.gpu);
    let find = |label: &str| ElementHandle::find_by_accessible_label(&window, label).next();
    assert!(find("说明：动态加速功耗").is_some());
    assert!(find("说明：温度上限").is_some());

    // Slider moves only stage a draft; nothing is written until the batch is applied.
    crate::bindings::set_power_draft(&device, gpu_boost.id, 7);
    assert_eq!(
        device.get_power_dirty_count(),
        0,
        "off-step values are ignored"
    );
    crate::bindings::set_power_draft(&device, gpu_boost.id, 25);
    assert_eq!(device.get_power_dirty_count(), 1);
    let staged = device.get_gpu_power_limits().row_data(0).unwrap();
    assert_eq!(
        (staged.watts, staged.draft, staged.choice_index),
        (15, 25, 3)
    );
    assert_eq!(
        crate::bindings::power_drafts(&device),
        [legion_common::PowerSetting {
            limit: legion_common::PowerLimit::GpuBoost,
            watts: 25
        }]
    );
    assert!(find("保存并应用").is_some());
    crate::bindings::reset_power_drafts(&device);
    assert_eq!(device.get_power_dirty_count(), 0);
    assert!(crate::bindings::power_drafts(&device).is_empty());
    assert_eq!(device.get_gpu_power_limits().row_data(0).unwrap().draft, 15);
    // The profile's fan starts on the firmware curve; no firmware table means 10% per level.
    assert!(device.get_fan_supported());
    assert_eq!(device.get_fan_mode(), 0);
    assert_eq!(device.get_fan_levels().row_count(), 10);
    assert_eq!(device.get_fan_percents().row_data(9), Some(100));
    assert_eq!(
        device.get_fan_curve().iter().collect::<Vec<_>>(),
        [10, 20, 30, 40, 50, 60, 70, 80, 90, 100]
    );
}

#[test]
fn fan_curve_edits_stay_monotone_and_map_to_the_nearest_percentage() {
    let mut levels = legion_common::DEFAULT_FAN_TABLE;
    crate::bindings::set_fan_level(&mut levels, 4, 9);
    assert_eq!(levels, [1, 2, 3, 4, 9, 9, 9, 9, 9, 10]);
    crate::bindings::set_fan_level(&mut levels, 2, 1);
    assert_eq!(levels, [1, 1, 1, 4, 9, 9, 9, 9, 9, 10]);
    crate::bindings::set_fan_level(&mut levels, 9, 1);
    assert_eq!(levels[9], 5, "the last point never drops below level 5");
    assert!(legion_common::validate_fan_table(&levels).is_ok());
    // 82WM speeds 1700..5400 RPM as percentages of 5400.
    let percents = [31, 35, 39, 43, 46, 54, 63, 69, 81, 100];
    assert_eq!(crate::bindings::nearest_level(&percents, 50.0), 5);
    assert_eq!(crate::bindings::nearest_level(&percents, 95.0), 10);
    assert_eq!(crate::bindings::nearest_level(&percents, -20.0), 1);
}

#[test]
fn mock_power_drafts_survive_mode_changes_and_follow_connection_and_firmware_grid() {
    use crate::bindings::{power_drafts, set_power_draft};
    use legion_common::{PerformanceMode, PowerLimit};
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 900));
    window.show().unwrap();
    let device = window.global::<Device>();
    let mut state = ViewState::default();
    let mut snapshot = MockHardware::default().snapshot();
    snapshot.performance_mode = None;
    snapshot.advanced.custom_power.as_mut().unwrap().active = true;
    state.update(&window, snapshot.clone());
    device.set_page(Page::Performance);
    let row = |limit| {
        let id = PowerLimit::ALL
            .iter()
            .position(|&value| value == limit)
            .unwrap() as i32;
        device
            .get_limits()
            .iter()
            .find(|value| value.id == id)
            .unwrap()
    };
    let pl1 = row(PowerLimit::CpuPl1);
    let boost = row(PowerLimit::GpuBoost);
    let rows = device.get_limits();
    let gpu_rows = device.get_gpu_power_limits();
    // The default profile starts from Extreme-mode values: PL1 65 W, boost 20 W -> 15 W step.
    assert_eq!((pl1.watts, boost.watts), (65, 15));
    set_power_draft(&device, pl1.id, 63);
    assert!(power_drafts(&device).is_empty());
    set_power_draft(&device, pl1.id, 55);
    set_power_draft(&device, boost.id, 25);

    snapshot
        .advanced
        .custom_power
        .as_mut()
        .unwrap()
        .fan_full_speed = Some(true);
    state.update(&window, snapshot.clone());
    assert_eq!(device.get_power_dirty_count(), 2);
    assert!(device.get_limits() == rows);
    assert!(device.get_gpu_power_limits() == gpu_rows);
    assert!(row(PowerLimit::GpuBoost).choices == boost.choices);

    let limits = &mut snapshot.advanced.custom_power.as_mut().unwrap().limits;
    let target = limits
        .iter_mut()
        .find(|limit| limit.limit == PowerLimit::CpuPl1)
        .unwrap();
    target.min_watts = 25;
    target.step_watts = 20;
    let target = limits
        .iter_mut()
        .find(|limit| limit.limit == PowerLimit::GpuBoost)
        .unwrap();
    target.steps = vec![0, 5, 10, 15, 25];
    state.update(&window, snapshot.clone());
    // 55 W is off the new 20 W grid and is dropped; the boost draft is still valid.
    assert_eq!(row(PowerLimit::CpuPl1).draft, 65);
    assert_eq!(row(PowerLimit::GpuBoost).draft, 25);
    assert_eq!(row(PowerLimit::GpuBoost).choice_index, 4);
    assert!(row(PowerLimit::GpuBoost).choices == boost.choices);
    assert_eq!(boost.choices.iter().collect::<Vec<_>>(), [0, 5, 10, 15, 25]);

    // Profiles are edited independently of the current mode.
    snapshot.performance_mode = Some(PerformanceMode::Balanced);
    snapshot.advanced.custom_power.as_mut().unwrap().active = false;
    state.update(&window, snapshot.clone());
    assert_eq!(device.get_power_dirty_count(), 1);
    assert!(!device.get_power_applies_now());
    device.set_connected(false);
    state.update(&window, snapshot);
    assert!(power_drafts(&device).is_empty());
}

#[test]
fn mock_power_help_tip_closes_on_tab_page_and_resize() {
    use crate::HelpTipState;
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 900));
    window.show().unwrap();
    let device = window.global::<Device>();
    let help = window.global::<HelpTipState>();
    ViewState::default().update(&window, MockHardware::default().snapshot());
    device.set_page(Page::Performance);
    let flush = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    let open = || {
        ElementHandle::find_by_accessible_label(&window, "说明：持续功耗上限")
            .find(|el| el.accessible_role() == Some(AccessibleRole::Button))
            .unwrap()
            .invoke_accessible_default_action();
        flush();
        assert_eq!(help.get_owner(), 0);
        assert!(help.get_text().contains("PL1"));
    };
    flush();
    open();
    device.set_performance_tab(1);
    flush();
    assert_eq!(help.get_owner(), -1);
    device.set_performance_tab(0);
    flush();
    open();
    window.window().set_size(PhysicalSize::new(800, 850));
    flush();
    assert_eq!(help.get_owner(), -1);
    open();
    device.set_page(Page::Battery);
    flush();
    assert_eq!(help.get_owner(), -1);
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
            .contains("已安装的 Legion Rust")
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

#[test]
fn plugin_ui_sidebar_and_page_slots_appear_dispatch_and_fallback_when_disabled() {
    use legion_common::{
        Extensions, PluginInfo,
        plugin_ui::{UiBadgeTone, UiContribution, UiControl, UiOption, UiSlot},
    };
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1020, 1200));
    window.show().unwrap();
    let device = window.global::<Device>();
    let state = std::rc::Rc::new(RefCell::new(ViewState::default()));

    let select_window = window.as_weak();
    let select_state = state.clone();
    device.on_select_plugin_view(move |plugin_id, view_id| {
        if let Some(window) = select_window.upgrade() {
            select_state
                .borrow()
                .open_plugin_view(&window, &plugin_id, &view_id);
        }
    });

    let toggle_event = std::rc::Rc::new(RefCell::new(None::<(String, String, String, bool)>));
    let toggle_sink = toggle_event.clone();
    device.on_plugin_ui_toggle(move |plugin_id, view_id, control_id, value| {
        *toggle_sink.borrow_mut() =
            Some((plugin_id.into(), view_id.into(), control_id.into(), value));
    });

    let button_event = std::rc::Rc::new(RefCell::new(None::<(String, String, String)>));
    let button_sink = button_event.clone();
    device.on_plugin_ui_button(move |plugin_id, view_id, control_id| {
        *button_sink.borrow_mut() = Some((plugin_id.into(), view_id.into(), control_id.into()));
    });

    let mut snapshot: legion_common::Snapshot =
        serde_json::from_str(r#"{"mock":true,"performance_modes":[]}"#).unwrap();
    snapshot.active_plugins = vec!["quick-controls".into()];
    snapshot.extensions = Some(Extensions {
        plugins: Some(vec![PluginInfo {
            id: "quick-controls".into(),
            enabled: true,
            can_enable: true,
            permissions: vec!["切换性能模式".into()],
            trust_tier: Some("development".into()),
        }]),
        plugin_ui: vec![
            UiContribution {
                plugin_id: "quick-controls".into(),
                id: "main".into(),
                slot: UiSlot::Sidebar,
                title: "快捷控制".into(),
                summary: Some("插件侧栏页面".into()),
                icon: Some("sliders".into()),
                controls: vec![
                    UiControl::Badge {
                        id: "status".into(),
                        label: "扩展运行中".into(),
                        tone: UiBadgeTone::Positive,
                    },
                    UiControl::Toggle {
                        id: "eco".into(),
                        label: "电池养护开关".into(),
                        description: None,
                        value: false,
                        enabled: true,
                    },
                    UiControl::Select {
                        id: "mode".into(),
                        label: "性能选择".into(),
                        description: None,
                        options: vec![
                            UiOption {
                                value: "quiet".into(),
                                label: "安静".into(),
                            },
                            UiOption {
                                value: "balanced".into(),
                                label: "均衡".into(),
                            },
                        ],
                        value: "balanced".into(),
                        enabled: true,
                    },
                    UiControl::Slider {
                        id: "limit".into(),
                        label: "温控阈值".into(),
                        description: None,
                        min: 60,
                        max: 95,
                        step: 5,
                        value: 80,
                        unit: Some("°C".into()),
                        enabled: true,
                    },
                    UiControl::Button {
                        id: "apply-quiet".into(),
                        label: "一键安静".into(),
                        description: None,
                        danger: false,
                        confirm_text: None,
                        enabled: true,
                    },
                    UiControl::Text {
                        id: "note".into(),
                        label: Some("状态说明".into()),
                        text: "就绪".into(),
                    },
                ],
            },
            UiContribution {
                plugin_id: "quick-controls".into(),
                id: "dash-card".into(),
                slot: UiSlot::Dashboard,
                title: "首页扩展区块".into(),
                summary: None,
                icon: None,
                controls: vec![UiControl::Button {
                    id: "dash-action".into(),
                    label: "首页快捷按钮".into(),
                    description: None,
                    danger: false,
                    confirm_text: None,
                    enabled: true,
                }],
            },
        ],
        ..Default::default()
    });
    state.borrow_mut().update(&window, snapshot.clone());

    assert_eq!(device.get_plugin_nav_items().row_count(), 1);
    assert_eq!(device.get_slot_dashboard_sections().row_count(), 1);
    let find = |label: &str| {
        ElementHandle::find_by_accessible_label(&window, label)
            .find(|el| el.size().width > 0.0 && el.size().height > 0.0)
    };

    // Dashboard slot renders injected button and dispatches action.
    find("首页快捷按钮")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(
        *button_event.borrow(),
        Some((
            "quick-controls".into(),
            "dash-card".into(),
            "dash-action".into()
        ))
    );

    // Dynamic sidebar item opens the generic PluginViewPage.
    find("快捷控制")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(device.get_page(), Page::PluginView);
    assert_eq!(device.get_active_plugin_title(), "快捷控制");

    ElementHandle::find_by_accessible_label(&window, "电池养护开关")
        .find(|el| {
            el.accessible_role() == Some(AccessibleRole::Switch)
                && el.size().width > 0.0
                && el.size().height > 0.0
        })
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(
        *toggle_event.borrow(),
        Some(("quick-controls".into(), "main".into(), "eco".into(), true))
    );

    find("一键安静")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(
        *button_event.borrow(),
        Some(("quick-controls".into(), "main".into(), "apply-quiet".into()))
    );

    // Updating a plugin toggle reuses both the slot section model and control model in place.
    let active_controls_ptr = device
        .get_active_plugin_view()
        .controls
        .as_any()
        .downcast_ref::<slint::VecModel<crate::PluginControlItem>>()
        .expect("active controls VecModel") as *const _;
    let dash_sections_ptr = device
        .get_slot_dashboard_sections()
        .as_any()
        .downcast_ref::<slint::VecModel<crate::PluginSectionItem>>()
        .expect("dashboard sections VecModel") as *const _;
    let UiControl::Toggle { value, .. } =
        &mut snapshot.extensions.as_mut().unwrap().plugin_ui[0].controls[1]
    else {
        panic!("expected toggle control at index 1");
    };
    *value = true;
    state.borrow_mut().update(&window, snapshot.clone());
    let active_controls_ptr_after = device
        .get_active_plugin_view()
        .controls
        .as_any()
        .downcast_ref::<slint::VecModel<crate::PluginControlItem>>()
        .expect("active controls VecModel") as *const _;
    let dash_sections_ptr_after = device
        .get_slot_dashboard_sections()
        .as_any()
        .downcast_ref::<slint::VecModel<crate::PluginSectionItem>>()
        .expect("dashboard sections VecModel") as *const _;
    assert_eq!(active_controls_ptr, active_controls_ptr_after);
    assert_eq!(dash_sections_ptr, dash_sections_ptr_after);
    assert!(
        device
            .get_active_plugin_view()
            .controls
            .row_data(1)
            .unwrap()
            .bool_value
    );

    // Disabling the plugin removes sidebar & slot contributions and falls back to Dashboard.
    snapshot.active_plugins.clear();
    snapshot.extensions.as_mut().unwrap().plugin_ui.clear();
    state.borrow_mut().update(&window, snapshot);
    assert_eq!(device.get_plugin_nav_items().row_count(), 0);
    assert_eq!(device.get_slot_dashboard_sections().row_count(), 0);
    assert_eq!(device.get_page(), Page::Dashboard);
    assert!(find("快捷控制").is_none());
    assert!(find("首页快捷按钮").is_none());
}

#[test]
fn declarative_v3_controls_and_new_slots_bind_and_confirm_inline() {
    use legion_common::{
        Extensions,
        plugin_ui::{UiBadgeTone, UiContribution, UiControl, UiDirectoryEntry, UiSlot},
    };

    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(1120, 2600));
    window.show().unwrap();
    let device = window.global::<Device>();
    let state = Rc::new(RefCell::new(ViewState::default()));

    let button_event = Rc::new(RefCell::new(None::<(String, String, String)>));
    let dir_remove_event = Rc::new(RefCell::new(None::<(String, String, String, String)>));
    let captured_btn = button_event.clone();
    device.on_plugin_ui_button(move |plugin_id, view_id, control_id| {
        *captured_btn.borrow_mut() = Some((plugin_id.into(), view_id.into(), control_id.into()));
    });
    let captured_dir = dir_remove_event.clone();
    device.on_plugin_ui_directory_remove(move |plugin_id, view_id, control_id, path| {
        *captured_dir.borrow_mut() = Some((
            plugin_id.into(),
            view_id.into(),
            control_id.into(),
            path.into(),
        ));
    });

    let mut snapshot: legion_common::Snapshot =
        serde_json::from_str(r#"{"mock":true,"performance_modes":[]}"#).unwrap();
    snapshot.active_plugins = vec!["custom-scanner".into()];
    snapshot.extensions = Some(Extensions {
        game_scheduler: Some(Default::default()),
        plugin_ui: vec![
            UiContribution {
                plugin_id: "custom-scanner".into(),
                id: "discovery-settings".into(),
                slot: UiSlot::GameSchedulerDiscovery,
                title: "自定义扫描配置".into(),
                summary: Some("声明式目录与过滤配置".into()),
                icon: Some("game".into()),
                controls: vec![
                    UiControl::Input {
                        id: "filter".into(),
                        label: "过滤规则".into(),
                        description: None,
                        placeholder: Some("输入关键字".into()),
                        value: "rpg".into(),
                        max_len: 64,
                        enabled: true,
                    },
                    UiControl::Progress {
                        id: "progress".into(),
                        label: "索引进度".into(),
                        detail: Some("75%".into()),
                        value: 75,
                        tone: UiBadgeTone::Accent,
                    },
                    UiControl::DirectoryList {
                        id: "dirs".into(),
                        label: "游戏目录".into(),
                        description: None,
                        items: vec![UiDirectoryEntry {
                            path: r"D:\Games\GOG".into(),
                            enabled: true,
                        }],
                        enabled: true,
                    },
                    UiControl::Button {
                        id: "reset".into(),
                        label: "重置配置".into(),
                        description: Some("清除自定义设置".into()),
                        danger: true,
                        confirm_text: Some("确定要重置全部设置吗？".into()),
                        enabled: true,
                    },
                ],
            },
            UiContribution {
                plugin_id: "custom-scanner".into(),
                id: "auto-card".into(),
                slot: UiSlot::Automation,
                title: "自动化扩展卡".into(),
                summary: None,
                icon: None,
                controls: vec![UiControl::Badge {
                    id: "state".into(),
                    label: "已就绪".into(),
                    tone: UiBadgeTone::Positive,
                }],
            },
        ],
        ..Default::default()
    });
    state.borrow_mut().update(&window, snapshot);
    device.set_game_loaded(true);

    assert_eq!(device.get_slot_game_discovery_sections().row_count(), 1);
    assert_eq!(device.get_slot_automation_sections().row_count(), 1);
    let discovery_section = device
        .get_slot_game_discovery_sections()
        .row_data(0)
        .unwrap();
    assert_eq!(discovery_section.controls.row_count(), 4);
    assert_eq!(
        discovery_section.controls.row_data(0).unwrap().placeholder,
        "输入关键字"
    );
    assert_eq!(
        discovery_section.controls.row_data(1).unwrap().int_value,
        75
    );
    assert_eq!(
        discovery_section
            .controls
            .row_data(2)
            .unwrap()
            .directories
            .row_count(),
        1
    );
    assert_eq!(
        discovery_section.controls.row_data(3).unwrap().confirm_text,
        "确定要重置全部设置吗？"
    );

    // Discovery slot sections default to collapsed and expand on demand.
    device.set_page(Page::Automation);
    device.set_game_tab(true);
    let find = |label: &str| {
        ElementHandle::find_by_accessible_label(&window, label)
            .find(|el| el.size().width > 0.0 && el.size().height > 0.0)
    };
    assert!(find("重置配置").is_none());
    find("展开")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);

    // Inline two-step confirmation for buttons with confirm_text.
    find("重置配置")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(button_event.borrow().is_none());
    find("确认执行")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(
        *button_event.borrow(),
        Some((
            "custom-scanner".into(),
            "discovery-settings".into(),
            "reset".into()
        ))
    );
    find("移除")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(
        *dir_remove_event.borrow(),
        Some((
            "custom-scanner".into(),
            "discovery-settings".into(),
            "dirs".into(),
            r"D:\Games\GOG".into(),
        ))
    );
    find("收起")
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    assert!(find("重置配置").is_none());
}

#[test]
fn dashboard_shows_gpu_oc_badge_instead_of_conservation() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    window.window().set_size(PhysicalSize::new(900, 620));
    window.show().unwrap();

    let mut state = ViewState::default();
    let mut snapshot = MockHardware::default().snapshot();
    snapshot.battery_conservation = Some(true);
    let gpu = snapshot.advanced.gpu_oc.as_mut().unwrap();
    gpu.supported = true;
    gpu.asleep = false;
    gpu.paused = false;
    gpu.enabled = true;
    gpu.record_offsets([100, 200]);
    state.update(&window, snapshot.clone());
    let has = |label: &str| {
        ElementHandle::find_by_accessible_label(&window, label)
            .any(|el| el.size().width > 0.0 && el.size().height > 0.0)
    };
    assert!(!has("电池养护开启"));
    assert!(!has("电池养护关闭"));
    assert!(has("GPU 超频开启"));

    let gpu = snapshot.advanced.gpu_oc.as_mut().unwrap();
    gpu.enabled = false;
    gpu.record_offsets([0, 0]);
    state.update(&window, snapshot.clone());
    assert!(has("GPU 超频关闭"));

    let gpu = snapshot.advanced.gpu_oc.as_mut().unwrap();
    gpu.paused = true;
    state.update(&window, snapshot.clone());
    assert!(has("GPU 超频已暂停"));

    let gpu = snapshot.advanced.gpu_oc.as_mut().unwrap();
    gpu.paused = false;
    gpu.asleep = true;
    state.update(&window, snapshot);
    assert!(has("GPU 超频休眠"));
}
