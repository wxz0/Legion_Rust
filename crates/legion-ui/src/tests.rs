use std::cell::Cell;
use std::rc::Rc;

use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, PhysicalSize, platform::PointerEventButton};

use crate::{AppWindow, Device, Page, Theme};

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
