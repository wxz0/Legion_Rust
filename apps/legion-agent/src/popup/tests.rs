use super::*;

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

fn edges(r: RECT) -> (i32, i32, i32, i32) {
    (r.left, r.top, r.right, r.bottom)
}

#[test]
fn positions_in_primary_work_area_at_common_dpis() {
    let work = rect(0, 0, 2560, 1540);
    for (dpi, expected) in [
        (96, (2204, 1408, 2544, 1524)),
        (144, (2026, 1342, 2536, 1516)),
        (168, (1937, 1309, 2532, 1512)),
    ] {
        assert_eq!(edges(popup_rect(work, dpi).unwrap()), expected);
    }
}

#[test]
fn respects_nonzero_origins_and_narrow_work_areas() {
    assert_eq!(
        edges(popup_rect(rect(-400, 100, 900, 800), 96).unwrap()),
        (544, 668, 884, 784),
    );
    assert_eq!(
        edges(popup_rect(rect(70, 40, 180, 90), 168).unwrap()),
        (83, 46, 167, 84),
    );
    assert_eq!(
        edges(popup_rect(rect(7, 8, 8, 9), 96).unwrap()),
        (7, 8, 8, 9)
    );
    assert!(popup_rect(rect(10, 20, 10, 100), 96).is_none());
    assert!(popup_rect(rect(10, 20, 100, 10), 96).is_none());
}

#[test]
fn clamps_duration_to_two_through_fifteen_seconds() {
    for (input, expected) in [
        (0, 2),
        (1, 2),
        (2, 2),
        (4, 4),
        (15, 15),
        (16, 15),
        (255, 15),
    ] {
        assert_eq!(popup_duration(input), Duration::from_secs(expected));
    }
}

fn example(accent: PopupAccent, duration_secs: u8) -> PopupNotice {
    let (title, detail) = match accent {
        PopupAccent::Boost => (
            "Legion Rust · 即将进入游戏模式",
            "清理内存 · 开启 Fn 锁 · 锁定触控板",
        ),
        PopupAccent::BatteryLimited => ("Legion Rust · 电池模式已限档", "已释放内存 1,280 MB"),
        PopupAccent::Restored => ("Legion Rust · 已恢复原状态", "已恢复游戏前的设备设置"),
    };
    PopupNotice {
        title: title.to_owned(),
        headline: "黑神话：悟空 → 野兽模式".to_owned(),
        detail: detail.to_owned(),
        accent,
        duration_secs,
    }
}

fn wait_for(description: &str, timeout: Duration, mut check: impl FnMut() -> bool) {
    let started = Instant::now();
    while !check() {
        assert!(started.elapsed() < timeout, "timed out: {description}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "opens a passive test notification on the interactive Windows desktop"]
fn interactive_popup_smoke() {
    use windows_sys::Win32::System::Threading::{
        GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources,
    };

    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;

    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE) };
    let budget = Duration::from_secs(2);
    let gdi = || unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
    // User32/DWM can lazily initialize process-wide objects on the first layered paint.
    // Warm up a full show/close and measure subsequent complete lifecycles against it.
    let warmup = PopupHost::start().expect("warm popup host");
    let warm_hwnd = warmup.hwnd as HWND;
    assert!(warmup.show(example(PopupAccent::Boost, 2)));
    wait_for("warm popup", budget, || unsafe {
        IsWindowVisible(warm_hwnd) != 0
    });
    unsafe { SendMessageW(warm_hwnd, WM_NULL, 0, 0) };
    drop(warmup);
    let baseline = gdi();
    let host = PopupHost::start().expect("start popup host");
    let hwnd = host.hwnd as HWND;
    let visible = || unsafe { IsWindowVisible(hwnd) != 0 };
    let foreground = unsafe { GetForegroundWindow() };

    assert_eq!(
        unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32 & EX_STYLE,
        EX_STYLE
    );
    assert!(!visible());
    assert!(host.show(example(PopupAccent::Boost, 2)));
    wait_for("first notice", budget, visible);
    assert_eq!(unsafe { GetForegroundWindow() }, foreground);
    assert_eq!(
        unsafe { SendMessageW(hwnd, WM_MOUSEACTIVATE, 0, 0) },
        MA_NOACTIVATE as LRESULT
    );
    let mut bounds = RECT::default();
    assert_ne!(unsafe { GetWindowRect(hwnd, &mut bounds) }, 0);
    let mut work = RECT::default();
    assert_ne!(
        unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0) },
        0
    );
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    assert_ne!(dpi, 0);
    assert_eq!(edges(bounds), edges(popup_rect(work, dpi).unwrap()));
    eprintln!(
        "Primary screen {}x{}, {} DPI, popup {:?}",
        unsafe { GetSystemMetrics(SM_CXSCREEN) },
        unsafe { GetSystemMetrics(SM_CYSCREEN) },
        dpi,
        edges(bounds)
    );

    thread::sleep(Duration::from_millis(1100));
    assert!(host.show(example(PopupAccent::BatteryLimited, 2)));
    thread::sleep(Duration::from_millis(1100));
    assert!(
        visible(),
        "second show should reset the timer on the same HWND"
    );
    assert_eq!(unsafe { FindWindowW(CLASS, null()) }, hwnd);
    assert!(unsafe { FindWindowExW(null_mut(), hwnd, CLASS, null()) }.is_null());
    assert_eq!(unsafe { GetForegroundWindow() }, foreground);
    // Refreshing the result should preserve the second alert's original deadline.
    wait_for("queue completion update", budget, || {
        host.update_if_visible(example(PopupAccent::BatteryLimited, 15))
    });
    wait_for("timer hides updated notice", budget, || !visible());

    for button in [WM_LBUTTONUP, WM_RBUTTONUP] {
        wait_for("queue restored notice", budget, || {
            host.show(example(PopupAccent::Restored, 15))
        });
        wait_for("restored notice", budget, visible);
        assert_ne!(unsafe { PostMessageW(hwnd, button, 0, 0) }, 0);
        wait_for("click hides popup", budget, || !visible());
        assert_eq!(unsafe { GetForegroundWindow() }, foreground);
        assert!(host.update_if_visible(example(PopupAccent::Restored, 15)));
        thread::sleep(Duration::from_millis(200));
        assert!(
            !visible(),
            "a completion update must not reopen a dismissed popup"
        );
    }

    // Drop while visible, then restart the same class to catch teardown issues.
    assert!(host.show(example(PopupAccent::Boost, 15)));
    wait_for("notice before shutdown", budget, visible);
    drop(host);
    assert_eq!(unsafe { IsWindow(hwnd) }, 0);
    assert!(unsafe { FindWindowW(CLASS, null()) }.is_null());
    assert_eq!(
        gdi(),
        baseline,
        "dropping the visible window should release its resources"
    );
    for _ in 0..3 {
        let restarted = PopupHost::start().expect("restart popup host");
        let restarted_hwnd = restarted.hwnd as HWND;
        assert!(restarted.show(example(PopupAccent::Boost, 2)));
        wait_for("restarted notice", budget, || unsafe {
            IsWindowVisible(restarted_hwnd) != 0
        });
        drop(restarted);
        assert_eq!(
            gdi(),
            baseline,
            "repeated paints must not grow the GDI handle count"
        );
    }
    let dc = unsafe { GetDC(null_mut()) };
    assert!(!dc.is_null());
    let fits = [144, 168].into_iter().all(|dpi| {
        [
            PopupAccent::Boost,
            PopupAccent::BatteryLimited,
            PopupAccent::Restored,
        ]
        .into_iter()
        .all(|accent| {
            let card = paint::Card::new(example(accent, 4), px(340, dpi), px(116, dpi), dpi);
            card.sample_text_fits(dc)
        })
    });
    unsafe { ReleaseDC(null_mut(), dc) };
    assert!(
        fits,
        "sample text must fit without ellipsis at 150% and 175%"
    );
    assert_eq!(gdi(), baseline, "GDI resources should return to baseline");
}
