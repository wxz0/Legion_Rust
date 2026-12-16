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

#[test]
fn computes_subpixel_progress_bar_and_edge_blend() {
    assert_eq!(
        paint::progress_bar(0, 0.5),
        paint::ProgressBar {
            filled_px: 0,
            edge_alpha: 0,
        }
    );
    assert_eq!(
        paint::progress_bar(300, 0.0),
        paint::ProgressBar {
            filled_px: 0,
            edge_alpha: 0,
        }
    );
    assert_eq!(
        paint::progress_bar(300, 1.0),
        paint::ProgressBar {
            filled_px: 300,
            edge_alpha: 0,
        }
    );
    assert_eq!(
        paint::progress_bar(100, 0.505),
        paint::ProgressBar {
            filled_px: 50,
            edge_alpha: 128,
        }
    );
    assert_eq!(
        paint::progress_bar(100, 0.5099),
        paint::ProgressBar {
            filled_px: 50,
            edge_alpha: 252,
        }
    );
    assert_eq!(
        paint::progress_bar(100, 0.50999),
        paint::ProgressBar {
            filled_px: 51,
            edge_alpha: 0,
        }
    );

    let bg = 10u32 | (20u32 << 8) | (30u32 << 16);
    let fg = 210u32 | (120u32 << 8) | (230u32 << 16);
    assert_eq!(paint::blend_color(bg, fg, 0), bg);
    assert_eq!(paint::blend_color(bg, fg, 255), fg);
    let mid = paint::blend_color(bg, fg, 128);
    assert_eq!(mid & 0xFF, 110);
    assert_eq!((mid >> 8) & 0xFF, 70);
    assert_eq!((mid >> 16) & 0xFF, 130);
}

#[test]
fn computes_antialiased_rounded_corners_and_premultiplies_alpha() {
    let width = px(340, 144);
    let height = px(116, 144);
    let radius = f64::from(px(12, 144));
    // Outer corners are fully transparent; flat edges and interior are fully opaque.
    assert_eq!(paint::rounded_rect_alpha(0, 0, width, height, radius), 0);
    assert_eq!(
        paint::rounded_rect_alpha(width - 1, height - 1, width, height, radius),
        0
    );
    assert_eq!(
        paint::rounded_rect_alpha(width / 2, 0, width, height, radius),
        255
    );
    assert_eq!(
        paint::rounded_rect_alpha(width / 2, height / 2, width, height, radius),
        255
    );
    // Corner arc must contain smooth intermediate anti-aliased alpha values.
    let mut partial = 0usize;
    let span = radius.ceil() as i32;
    for y in 0..span {
        for x in 0..span {
            let a = paint::rounded_rect_alpha(x, y, width, height, radius);
            if a > 0 && a < 255 {
                partial += 1;
            }
        }
    }
    assert!(
        partial >= 10,
        "expected smooth partial-alpha corner arc, got {partial} partial pixels"
    );
    // Premultiplication check (BGRA layout).
    assert_eq!(paint::premultiply_bgra(0x00FF_8040, 0), 0);
    assert_eq!(paint::premultiply_bgra(0x00FF_8040, 255), 0xFFFF_8040);
    assert_eq!(paint::premultiply_bgra(0x00FF_8040, 128), 0x8080_4020);
}

#[test]
fn update_layered_window_succeeds_for_initial_and_progress_tick_presents() {
    let instance = unsafe { GetModuleHandleW(null()) };
    assert!(!instance.is_null());
    let hwnd = unsafe {
        CreateWindowExW(
            EX_STYLE,
            w!("STATIC"),
            null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    assert!(!hwnd.is_null());
    let width = px(340, 144);
    let height = px(116, 144);
    let mut active = Active {
        card: paint::Card::new(example(PopupAccent::Boost, 4), width, height, 144),
        origin: POINT { x: 0, y: 0 },
        started: Instant::now(),
        duration: Duration::from_secs(4),
        last_bar: None,
    };
    let initial = paint::present(hwnd, &mut active, true);
    active.started = Instant::now() - Duration::from_secs(2);
    let tick = paint::present(hwnd, &mut active, false);
    unsafe { DestroyWindow(hwnd) };
    initial.expect("initial UpdateLayeredWindow with reposition=true must succeed");
    tick.expect("progress tick UpdateLayeredWindow with reposition=false must succeed");
}

#[test]
fn paints_empty_lines_without_passing_dangling_pointer_to_draw_text() {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, SelectObject,
    };

    let screen = unsafe { GetDC(null_mut()) };
    assert!(!screen.is_null());
    let mem_dc = unsafe { CreateCompatibleDC(screen) };
    let width = px(340, 144);
    let height = px(116, 144);
    let bitmap = unsafe { CreateCompatibleBitmap(screen, width, height) };
    unsafe { ReleaseDC(null_mut(), screen) };
    assert!(!mem_dc.is_null() && !bitmap.is_null());
    let old = unsafe { SelectObject(mem_dc, bitmap) };

    let mut card = paint::Card::new(
        PopupNotice {
            title: "Legion Rust · 游戏调度".into(),
            headline: "Stardew Valley · 野兽模式".into(),
            detail: String::new(),
            accent: PopupAccent::Boost,
            duration_secs: 4,
        },
        width,
        height,
        144,
    );
    card.paint_into_dc(mem_dc, 0.75);
    assert!(card.sample_text_fits(mem_dc));

    // Also verify all-empty lines on in-place update (e.g. when cleanup skipped due to cooldown).
    card.update(PopupNotice {
        title: String::new(),
        headline: String::new(),
        detail: String::new(),
        accent: PopupAccent::Restored,
        duration_secs: 4,
    });
    card.paint_into_dc(mem_dc, 0.25);
    assert!(card.sample_text_fits(mem_dc));

    unsafe {
        SelectObject(mem_dc, old);
        DeleteDC(mem_dc);
        DeleteObject(bitmap);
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
