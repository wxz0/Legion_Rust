//! Loads `.exe` icons for the game list off the UI thread and caches them per path.
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::c_void,
    mem::{size_of, zeroed},
    ptr::null_mut,
};

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use windows_sys::Win32::{
    Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
        DeleteObject, GetDIBits, GetObjectW,
    },
    UI::{
        Shell::SHDefExtractIconW,
        WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO},
    },
};

/// Pixel size requested from the shell; the list shows it at 32 logical pixels.
const ICON_SIZE: u32 = 48;

type Pixels = SharedPixelBuffer<Rgba8Pixel>;

thread_local! {
    static CACHE: RefCell<HashMap<String, Option<Image>>> = RefCell::new(HashMap::new());
    static PENDING: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static ON_LOADED: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Called on the UI thread after a batch of icons has been loaded.
pub(crate) fn on_loaded(callback: impl Fn() + 'static) {
    ON_LOADED.with_borrow_mut(|slot| *slot = Some(Box::new(callback)));
}

/// Returns the cached icon. A path seen for the first time is added to `queue`.
pub(crate) fn lookup(path: &str, queue: &mut Vec<String>) -> Option<Image> {
    let key = path.to_lowercase();
    if let Some(hit) = CACHE.with_borrow(|cache| cache.get(&key).cloned()) {
        return hit;
    }
    if PENDING.with_borrow_mut(|pending| pending.insert(key)) {
        queue.push(path.to_owned());
    }
    None
}

/// Extracts the queued icons on a worker thread, then refreshes the list once.
pub(crate) fn load(paths: Vec<String>) {
    if paths.is_empty() || cfg!(test) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("exe-icons".into())
        .spawn(move || {
            let loaded: Vec<(String, Option<Pixels>)> = paths
                .into_iter()
                .map(|path| (path.to_lowercase(), extract(&path)))
                .collect();
            let _ = slint::invoke_from_event_loop(move || {
                CACHE.with_borrow_mut(|cache| {
                    PENDING.with_borrow_mut(|pending| {
                        for (key, pixels) in loaded {
                            pending.remove(&key);
                            cache.insert(key, pixels.map(Image::from_rgba8));
                        }
                    });
                });
                ON_LOADED.with_borrow(|callback| {
                    if let Some(callback) = callback {
                        callback();
                    }
                });
            });
        });
}

fn extract(path: &str) -> Option<Pixels> {
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let mut icon: HICON = null_mut();
    // S_OK only: S_FALSE means the file has no icon.
    let result =
        unsafe { SHDefExtractIconW(wide.as_ptr(), 0, 0, &mut icon, null_mut(), ICON_SIZE) };
    if result != 0 || icon.is_null() {
        return None;
    }
    let pixels = unsafe { icon_pixels(icon) };
    unsafe { DestroyIcon(icon) };
    pixels
}

/// Reads an icon into straight-alpha RGBA. Icons without an alpha channel use their mask.
unsafe fn icon_pixels(icon: HICON) -> Option<Pixels> {
    let mut info: ICONINFO = unsafe { zeroed() };
    if unsafe { GetIconInfo(icon, &mut info) } == 0 {
        return None;
    }
    let pixels = unsafe { read_bitmaps(&info) };
    unsafe {
        if !info.hbmColor.is_null() {
            DeleteObject(info.hbmColor);
        }
        if !info.hbmMask.is_null() {
            DeleteObject(info.hbmMask);
        }
    }
    pixels
}

unsafe fn read_bitmaps(info: &ICONINFO) -> Option<Pixels> {
    if info.hbmColor.is_null() {
        return None;
    }
    let mut bitmap: BITMAP = unsafe { zeroed() };
    let read = unsafe {
        GetObjectW(
            info.hbmColor,
            size_of::<BITMAP>() as i32,
            (&mut bitmap as *mut BITMAP).cast::<c_void>(),
        )
    };
    let (width, height) = (bitmap.bmWidth, bitmap.bmHeight);
    if read == 0 || !(1..=256).contains(&width) || !(1..=256).contains(&height) {
        return None;
    }
    let mut header: BITMAPINFO = unsafe { zeroed() };
    header.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..unsafe { zeroed() }
    };
    let mut bgra = vec![0u8; (width * height * 4) as usize];
    let dc = unsafe { CreateCompatibleDC(null_mut()) };
    if dc.is_null() {
        return None;
    }
    let lines = unsafe {
        GetDIBits(
            dc,
            info.hbmColor,
            0,
            height as u32,
            bgra.as_mut_ptr().cast(),
            &mut header,
            DIB_RGB_COLORS,
        )
    };
    if lines == height
        && !bgra.as_chunks::<4>().0.iter().any(|px| px[3] != 0)
        && !info.hbmMask.is_null()
    {
        let mut mask = vec![0u8; bgra.len()];
        let mut mask_header = header;
        let mask_lines = unsafe {
            GetDIBits(
                dc,
                info.hbmMask,
                0,
                height as u32,
                mask.as_mut_ptr().cast(),
                &mut mask_header,
                DIB_RGB_COLORS,
            )
        };
        if mask_lines == height {
            for (px, m) in bgra
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(mask.as_chunks::<4>().0)
            {
                px[3] = if m[0] == 0 { 255 } else { 0 };
            }
        }
    }
    unsafe { DeleteDC(dc) };
    if lines != height {
        return None;
    }
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Some(Pixels::clone_from_slice(&bgra, width as u32, height as u32))
}
