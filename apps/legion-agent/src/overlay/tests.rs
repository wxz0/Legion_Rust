use super::*;
use legion_common::overlay::OverlayLayout;
use windows_sys::Win32::System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources};

fn frame(layout: OverlayLayout) -> OverlayFrame {
    OverlayFrame {
        config: OverlayConfig {
            layout,
            ..Default::default()
        },
        telemetry: Telemetry {
            cpu_mhz: Some(5020),
            gpu_mhz: Some(900),
            gpu_percent: Some(85),
            gpu_power_mw: Some(115_500),
            gpu_vram_percent: Some(62),
            memory_percent: Some(50),
            ..Default::default()
        },
        fps: FpsReading {
            fps: Some(144),
            one_percent_low: None,
        },
        drag_unlocked: false,
    }
}

#[test]
fn formats_enabled_metrics_in_both_layouts() {
    for mode in [OverlayLayout::Horizontal, OverlayLayout::Vertical] {
        let frame = frame(mode);
        let groups = layout::groups(&frame.config, frame.telemetry, frame.fps, None);
        assert_eq!(
            groups.iter().map(|group| group.label).collect::<Vec<_>>(),
            ["FPS", "1% Low", "GPU", "CPU", "DRAM"]
        );
        assert_eq!(groups[1].values, ["--"]);
        assert_eq!(groups[2].values, ["85%", "900MHz", "116W", "62% VRAM"]);
        assert_eq!(groups[3].values, ["--", "5.02GHz"]);
    }
}

#[test]
fn anchors_work_with_dpi_negative_monitors_and_out_of_bounds_coordinates() {
    let work = RECT {
        left: -1000,
        top: 40,
        right: 0,
        bottom: 740,
    };
    let size = SIZE { cx: 200, cy: 50 };
    let mut config = OverlayConfig::default();
    for (anchor, x, y) in [
        (OverlayAnchor::TopLeft, -982, 58),
        (OverlayAnchor::TopRight, -218, 58),
        (OverlayAnchor::BottomLeft, -982, 672),
        (OverlayAnchor::BottomRight, -218, 672),
        (OverlayAnchor::Custom, -1000, 690),
    ] {
        config.anchor = anchor;
        config.custom_x = i32::MIN;
        config.custom_y = i32::MAX;
        let point = layout::origin(&config, work, size, 144);
        assert_eq!((point.x, point.y), (x, y));
    }
    assert_eq!(layout::stable_width(204, 208, 144, 1000), 208);
    assert_eq!(layout::stable_width(210, 208, 144, 1000), 210);
    assert_eq!(layout::stable_width(90, 208, 96, 1000), 122);
}

#[test]
fn fullscreen_rect_check_matches_exact_and_oversized_bounds() {
    let monitor = RECT {
        left: 0,
        top: 0,
        right: 2560,
        bottom: 1600,
    };
    assert!(rect_covers(monitor, monitor));
    assert!(rect_covers(
        RECT {
            left: -8,
            top: -8,
            right: 2568,
            bottom: 1608,
        },
        monitor
    ));
    assert!(!rect_covers(
        RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1552,
        },
        monitor
    ));
}

#[test]
fn blends_text_against_a_premultiplied_background() {
    let backdrop = paint::source_over(0, 0x102030, 100);
    assert_eq!(paint::source_over(backdrop, 0xffffff, 0), backdrop);
    assert_eq!(paint::source_over(backdrop, 0xffffff, 255), 0xffffffff);
    let output = paint::source_over(backdrop, 0xff8030, 128);
    assert_eq!(output >> 24, 178);
    for shift in [0, 8, 16] {
        assert!(((output >> shift) & 255) <= output >> 24);
    }
}

#[test]
fn publishes_both_layouts_to_a_hidden_layered_window() {
    let hwnd = unsafe {
        CreateWindowExW(
            EX_STYLE,
            w!("STATIC"),
            null(),
            WS_POPUP,
            0,
            0,
            10,
            10,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    };
    assert!(!hwnd.is_null());
    let mut renderer = Renderer::default();
    let result = [OverlayLayout::Horizontal, OverlayLayout::Vertical]
        .into_iter()
        .try_for_each(|mode| {
            let frame = frame(mode);
            let groups = layout::groups(&frame.config, frame.telemetry, frame.fps, None);
            renderer.draw(
                hwnd,
                &frame.config,
                &groups,
                placement(POINT::default())?,
                false,
            )
        });
    unsafe { DestroyWindow(hwnd) };
    result.expect("publish overlay to Win32 layered window");
}

#[test]
#[ignore = "shows two passive overlays on the interactive desktop"]
fn interactive_overlay_smoke() {
    use std::time::Duration;
    let before = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
    let foreground = unsafe { GetForegroundWindow() };
    let (events, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let host = OverlayHost::start(events).unwrap();
    for mode in [OverlayLayout::Horizontal, OverlayLayout::Vertical] {
        assert!(host.update(Some(frame(mode))));
        thread::sleep(Duration::from_secs(2));
        assert_eq!(unsafe { GetForegroundWindow() }, foreground);
    }
    assert!(host.update(None));
    drop(host);
    assert_eq!(
        unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) },
        before
    );
}
